//! A pinned `scip-typescript` that Connor fetches once into `~/.connor/tools` (#633), for a
//! repo that does not list it as a dev dependency. A pinned Bun installs it from a
//! lockfile kept in this repo into Connor's folder (#795): no Node or npm needed, and
//! never into the repo's `package.json` or `node_modules`. Other pinned binaries
//! (rust-analyzer) use the same consent and `crate::tools`.
//!
//! Lookup order for a TypeScript project: the repo's `node_modules/.bin`, `PATH`, then the
//! fetched copy. Fetching needs a yes: the prompt in a terminal, `--fetch-tools`, or
//! `tools.fetch: on` in `~/.connor/settings.jsonc` (a user-level key: no repo file can set
//! it). Nothing else ever downloads.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::bun::{BUN, BunInstall, BunPackage, SCIP_PYTHON_BUN, SCIP_TYPESCRIPT_BUN, ToolPlace};
use super::cache::{IndexError, IndexerKind};
use super::langs::LangIndexers;
use super::langs::SCIP_GO;
use super::rust_analyzer::RUST_ANALYZER;
use super::rust_analyzer::RustAnalyzer;
use super::rust_sources::RustSources;
use super::worktree::WorktreeIndexHelpers;
use super::{MissingFix, SCIP_TYPESCRIPT_VERSION, ScipHelpers};
use crate::scope::RepoTrust;
use crate::tools::{Downloader, HttpDownloader, PinnedTool, ToolStore};

/// The npm package of the TypeScript indexer.
pub const SCIP_TYPESCRIPT_PACKAGE: &str = "@sourcegraph/scip-typescript";
/// The tool's folder under the home folder; one subfolder per version.
const TOOLS_DIR: &str = ".connor/tools/scip-typescript";
/// The program inside a version folder.
#[cfg(windows)]
const BIN: &str = "node_modules/.bin/scip-typescript.cmd";
#[cfg(not(windows))]
const BIN: &str = "node_modules/.bin/scip-typescript";

/// A language whose indexer `--skip-index` can turn off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IndexLanguage {
    Rust,
    Typescript,
    Python,
    Go,
}

impl IndexLanguage {
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "rust" => Some(Self::Rust),
            "typescript" | "ts" => Some(Self::Typescript),
            "python" | "py" => Some(Self::Python),
            "go" | "golang" => Some(Self::Go),
            _ => None,
        }
    }

    pub const ALL: [Self; 4] = [Self::Rust, Self::Typescript, Self::Python, Self::Go];

    /// The pinned indexer Connor can fetch for this language (#798).
    pub fn pinned(self) -> &'static dyn PinnedFetch {
        match self {
            Self::Rust => &RUST_ANALYZER,
            Self::Typescript => &SCIP_TYPESCRIPT_BUN,
            Self::Python => &SCIP_PYTHON_BUN,
            Self::Go => &SCIP_GO,
        }
    }

    /// The name `--skip-index` takes.
    pub fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Typescript => "typescript",
            Self::Python => "python",
            Self::Go => "go",
        }
    }

    /// The name in a sentence: `Rust`, `TypeScript`.
    pub fn title(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Typescript => "TypeScript",
            Self::Python => "Python",
            Self::Go => "Go",
        }
    }

    pub(super) fn of(kind: &IndexerKind) -> Self {
        match kind {
            IndexerKind::Rust => Self::Rust,
            IndexerKind::Ts { .. } => Self::Typescript,
            IndexerKind::Python { .. } => Self::Python,
            IndexerKind::Go { .. } => Self::Go,
        }
    }

    /// The language of an index label (`rust`, `ts <project>`, `python <project>`,
    /// `go <module>`).
    pub fn of_label(label: &str) -> Self {
        match label.split(' ').next() {
            Some("rust") => Self::Rust,
            Some("python") => Self::Python,
            Some("go") => Self::Go,
            _ => Self::Typescript,
        }
    }
}

/// The indexers this process skips (`--skip-index`, `index.skip`): they never run, and
/// the code they cover is reported as not indexed, never as passing.
pub struct IndexSkip;

static SKIP: OnceLock<Vec<IndexLanguage>> = OnceLock::new();

impl IndexSkip {
    /// Sets the skipped languages of this process (the CLI, once at start).
    pub fn configure(languages: Vec<IndexLanguage>) {
        let _ = SKIP.set(languages);
    }

    /// `typescript,rust` (the `index.skip` setting): the known names, the unknown ones.
    pub fn parse_list(text: &str) -> (Vec<IndexLanguage>, Vec<String>) {
        let mut known = Vec::new();
        let mut unknown = Vec::new();
        for name in text.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            match IndexLanguage::parse(name) {
                Some(language) => known.push(language),
                None => unknown.push(name.to_string()),
            }
        }
        (known, unknown)
    }

    pub fn skips_language(language: IndexLanguage) -> bool {
        SKIP.get().is_some_and(|skip| skip.contains(&language))
    }

    pub(super) fn skips(kind: &IndexerKind) -> bool {
        Self::skips_language(IndexLanguage::of(kind))
    }
}

/// When Connor may fetch the pinned `scip-typescript`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchPolicy {
    /// Ask once in a terminal (`connor check`, `connor init`); never fetch elsewhere.
    Ask,
    /// Fetch without asking: `--fetch-tools`, or `tools.fetch: on` in the user settings.
    Always,
    /// Never fetch and never ask: `tools.fetch: off`.
    Never,
}

impl FetchPolicy {
    /// The `tools.fetch` setting: `on`, `off`, anything else is `ask`.
    pub fn from_setting(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("on") => Self::Always,
            Some("off") => Self::Never,
            _ => Self::Ask,
        }
    }
}

/// Installs an npm package under a folder. The real one uses the pinned Bun; tests use
/// a fake.
pub trait ToolInstaller {
    /// Installs `package` (`name@version`) so that its programs land in
    /// `<prefix>/node_modules/.bin`; `store` holds the other pinned tools (Bun).
    fn install(&self, store: &ToolStore, prefix: &Path, package: &str) -> Result<(), String>;
}

/// The pinned `scip-typescript` installed by the pinned Bun from the lockfile in this
/// repo (#795): no Node or npm needed, no install scripts, every package's sha512 fixed.
pub struct BunInstaller;

impl ToolInstaller for BunInstaller {
    fn install(&self, store: &ToolStore, prefix: &Path, _package: &str) -> Result<(), String> {
        let target = PinnedTool::current_target();
        let place = ToolPlace {
            store,
            target: &target,
            host: store,
        };
        BunInstall::install(&place, prefix, &SCIP_TYPESCRIPT_BUN, &HttpDownloader)
    }
}

/// A pinned binary Connor can fetch into `~/.connor/tools/<name>/<version>/`: an
/// upstream archive ([`PinnedTool`]) or an npm indexer that the pinned Bun installs
/// ([`BunPackage`]).
pub trait PinnedFetch {
    fn name(&self) -> &'static str;
    fn version(&self) -> &'static str;
    /// Has a build for `target` (`macos-aarch64`, …).
    fn available_for(&self, target: &str) -> bool;
    /// The fetched program, when it is there.
    fn installed(&self, store: &ToolStore) -> Option<PathBuf>;
    /// Fetches the build of `place.target` into `place.store` (a no-op when it is
    /// there); returns the program.
    fn fetch_for(
        &self,
        place: &ToolPlace<'_>,
        downloader: &dyn Downloader,
    ) -> Result<PathBuf, String>;

    /// Has a build for this machine.
    fn available(&self) -> bool {
        self.available_for(&PinnedTool::current_target())
    }

    /// Fetches this machine's build into `store`.
    fn fetch(&self, store: &ToolStore, downloader: &dyn Downloader) -> Result<PathBuf, String> {
        let target = PinnedTool::current_target();
        let place = ToolPlace {
            store,
            target: &target,
            host: store,
        };
        self.fetch_for(&place, downloader)
    }

    /// Name and version, for the decline file.
    fn as_tool(&self) -> PinnedTool {
        PinnedTool {
            name: self.name(),
            version: self.version(),
            assets: &[],
        }
    }
}

impl PinnedFetch for PinnedTool {
    fn name(&self) -> &'static str {
        self.name
    }

    fn version(&self) -> &'static str {
        self.version
    }

    fn available_for(&self, target: &str) -> bool {
        self.asset_for(target).is_some()
    }

    fn installed(&self, store: &ToolStore) -> Option<PathBuf> {
        store.installed(self)
    }

    fn fetch_for(
        &self,
        place: &ToolPlace<'_>,
        downloader: &dyn Downloader,
    ) -> Result<PathBuf, String> {
        place.store.install_for(self, place.target, downloader)
    }
}

impl PinnedFetch for BunPackage {
    fn name(&self) -> &'static str {
        self.program
    }

    fn version(&self) -> &'static str {
        self.version
    }

    fn available_for(&self, target: &str) -> bool {
        BUN.asset_for(target).is_some()
    }

    fn installed(&self, store: &ToolStore) -> Option<PathBuf> {
        Some(self.launcher(&store.dir(&self.as_tool()))).filter(|bin| bin.is_file())
    }

    /// Installs into a temp folder beside the version folder and renames it on success,
    /// so a failed or interrupted install never leaves a copy that looks usable.
    fn fetch_for(
        &self,
        place: &ToolPlace<'_>,
        downloader: &dyn Downloader,
    ) -> Result<PathBuf, String> {
        let store = place.store;
        let dir = store.dir(&self.as_tool());
        if self.launcher(&dir).is_file() {
            return Ok(self.launcher(&dir));
        }
        let parent = store.root().join(self.program);
        std::fs::create_dir_all(&parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
        let tmp = parent.join(format!("{}.{}.tmp", self.version, std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)
            .map_err(|err| format!("cannot create {}: {err}", tmp.display()))?;
        let installed = BunInstall::install(place, &tmp, self, downloader).and_then(|()| {
            match std::fs::rename(&tmp, &dir) {
                Ok(()) => Ok(()),
                // Another process installed it first.
                Err(_) if self.launcher(&dir).is_file() => Ok(()),
                Err(err) => Err(format!(
                    "cannot move the install to {}: {err}",
                    dir.display()
                )),
            }
        });
        let _ = std::fs::remove_dir_all(&tmp);
        installed.map(|()| self.launcher(&dir))
    }
}

/// The indexers shipped in the release archive next to the `connor` binary (#811):
/// `<folder of the real executable>/tools`, laid out like `~/.connor/tools`. Looked up
/// before anything else: they are what this connor was released and tested with.
/// Read only; never fetched into.
pub struct Bundled;

static BUNDLED: OnceLock<Option<ToolStore>> = OnceLock::new();

impl Bundled {
    pub fn store() -> Option<&'static ToolStore> {
        BUNDLED
            .get_or_init(|| {
                let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
                Self::beside(&exe)
            })
            .as_ref()
    }

    /// The `tools` folder beside `exe`, when there is one.
    pub fn beside(exe: &Path) -> Option<ToolStore> {
        let dir = exe.parent()?.join("tools");
        dir.is_dir().then(|| ToolStore::new(dir))
    }

    /// The bundled program of `tool`, when the archive has one for this machine.
    pub fn program(tool: &dyn PinnedFetch) -> Option<PathBuf> {
        tool.installed(Self::store()?)
    }
}

/// A path under the home folder as `~/…`, for questions and hints.
struct ToolsHome;

impl ToolsHome {
    fn display(path: &Path) -> String {
        crate::scope::UserHome::dir()
            .and_then(|home| path.strip_prefix(home).ok())
            .map_or_else(
                || path.display().to_string(),
                |rest| format!("~/{}", rest.display()),
            )
    }
}

/// What the terminal offer did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchOutcome {
    /// Fetched; the program's path.
    Fetched(PathBuf),
    /// The user said no; remembered, so later runs do not ask again.
    Declined,
    /// The user said yes, but the install failed.
    Failed(String),
}

/// One indexer the repo's code needs, and where it was found (`connor doctor`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexerNeed {
    pub language: IndexLanguage,
    /// The TypeScript or Python project or Go module (repo-relative, `.` for the root);
    /// `.` for Rust.
    pub project: String,
    /// The indexer program, when it is installed.
    pub program: Option<PathBuf>,
    /// Why there is no program: not installed, or skipped on purpose (`fix.skipped`).
    pub reason: Option<String>,
    /// How to get it; empty when `program` is set.
    pub fix: MissingFix,
}

impl IndexerNeed {
    fn of(language: IndexLanguage, project: &str, found: Result<PathBuf, IndexError>) -> Self {
        let (program, reason, fix) = match found {
            Ok(program) => (Some(program), None, MissingFix::default()),
            Err(err) => (None, Some(err.reason), err.missing.unwrap_or_default()),
        };
        Self {
            language,
            project: project.to_string(),
            program,
            reason,
            fix,
        }
    }
}

/// Where the fetched tools live and whether Connor may fetch them.
#[derive(Clone, Debug)]
pub struct ScipTools {
    home: PathBuf,
    policy: FetchPolicy,
}

static GLOBAL: OnceLock<ScipTools> = OnceLock::new();

impl ScipTools {
    pub fn new(home: &Path, policy: FetchPolicy) -> Self {
        Self {
            home: home.to_path_buf(),
            policy,
        }
    }

    /// Sets the tools of this process (the CLI, once at start). Without it (tests) the
    /// fetched copy is never looked up and nothing is fetched.
    pub fn configure(tools: Self) {
        let _ = GLOBAL.set(tools);
    }

    pub fn global() -> Option<&'static Self> {
        GLOBAL.get()
    }

    pub fn policy(&self) -> FetchPolicy {
        self.policy
    }

    /// The tools folder `~/.connor/tools` of the pinned binaries (#792).
    pub fn store(&self) -> ToolStore {
        ToolStore::under_home(&self.home)
    }

    /// A pinned binary: the fetched copy, or a new fetch when the policy says
    /// [`FetchPolicy::Always`]. Never asks.
    pub fn pinned(&self, tool: &dyn PinnedFetch) -> Option<PathBuf> {
        let store = self.store();
        if let Some(bin) = tool.installed(&store) {
            return Some(bin);
        }
        if self.policy != FetchPolicy::Always || !tool.available() {
            return None;
        }
        tool.fetch(&store, &HttpDownloader)
            .inspect_err(|err| tracing::warn!("cannot fetch {}: {err}", tool.name()))
            .ok()
    }

    /// A pinned program that is there: the bundled copy, else the fetched one. Never
    /// fetches.
    pub fn present(tool: &dyn PinnedFetch) -> Option<PathBuf> {
        Bundled::program(tool).or_else(|| tool.installed(&Self::global()?.store()))
    }

    /// Fetches a pinned binary now, whatever the policy: `connor tools install`, an
    /// explicit request. A no-op when it is there.
    pub fn fetch_now(
        &self,
        tool: &dyn PinnedFetch,
        downloader: &dyn Downloader,
    ) -> Result<PathBuf, String> {
        if !tool.available() {
            return Err(format!(
                "{} {} has no build for {}",
                tool.name(),
                tool.version(),
                PinnedTool::current_target()
            ));
        }
        tool.fetch(&self.store(), downloader)
    }

    /// The terminal offer for a pinned binary, at most once: when the policy is
    /// [`FetchPolicy::Ask`], it is not fetched, the user has not said no before, and
    /// `needed` says why it is needed (`None`: not needed). `ask` shows the question and
    /// returns the answer. `None` when nothing was asked.
    pub fn offer_pinned(
        &self,
        tool: &dyn PinnedFetch,
        needed: Option<&str>,
        ask: &mut dyn FnMut(&str) -> bool,
        downloader: &dyn Downloader,
    ) -> Option<FetchOutcome> {
        let store = self.store();
        let needed = needed?;
        let named = tool.as_tool();
        if self.policy != FetchPolicy::Ask
            || !tool.available()
            || tool.installed(&store).is_some()
            || store.declined(&named)
        {
            return None;
        }
        let question = format!(
            "{needed}\nDownload {} {} once into {} (used for every repo; nothing in the repo changes)? [y/N] ",
            named.name,
            named.version,
            ToolsHome::display(&store.dir(&named)),
        );
        if !ask(&question) {
            return Some(match store.decline(&named) {
                Ok(()) => FetchOutcome::Declined,
                Err(err) => FetchOutcome::Failed(err),
            });
        }
        Some(match tool.fetch(&store, downloader) {
            Ok(bin) => FetchOutcome::Fetched(bin),
            Err(err) => FetchOutcome::Failed(err),
        })
    }

    /// `npm install --prefix ~/.connor/tools/scip-typescript/<version> …`: the command that
    /// installs the pinned copy by hand, for a user who has Node and declined the fetch.
    pub fn install_command() -> String {
        format!(
            "npm install --prefix ~/{TOOLS_DIR}/{SCIP_TYPESCRIPT_VERSION} {}",
            Self::package()
        )
    }

    /// The folder of the pinned version.
    pub fn dir(&self) -> PathBuf {
        self.home.join(TOOLS_DIR).join(SCIP_TYPESCRIPT_VERSION)
    }

    /// The fetched program, when it is there.
    pub fn installed(&self) -> Option<PathBuf> {
        Some(self.dir().join(BIN)).filter(|bin| bin.is_file())
    }

    /// True when the user said no to fetching this version.
    pub fn declined(&self) -> bool {
        self.declined_file().is_file()
    }

    /// Remembers a no, so later runs do not ask again.
    pub fn decline(&self) -> Result<(), String> {
        let file = self.declined_file();
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
        }
        std::fs::write(&file, "declined; delete this file to be asked again\n")
            .map_err(|err| format!("cannot write {}: {err}", file.display()))
    }

    fn declined_file(&self) -> PathBuf {
        self.home
            .join(TOOLS_DIR)
            .join(format!("declined-{SCIP_TYPESCRIPT_VERSION}"))
    }

    fn package() -> String {
        format!("{SCIP_TYPESCRIPT_PACKAGE}@{SCIP_TYPESCRIPT_VERSION}")
    }

    /// Installs the pinned version into a temp folder beside [`Self::dir`] and renames it
    /// on success, so a failed or interrupted install never leaves a copy that looks
    /// usable. Returns the program.
    pub fn fetch(&self, installer: &dyn ToolInstaller) -> Result<PathBuf, String> {
        if let Some(bin) = self.installed() {
            return Ok(bin);
        }
        let dir = self.dir();
        let parent = dir.parent().unwrap_or(&self.home).to_path_buf();
        std::fs::create_dir_all(&parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
        let tmp = parent.join(format!(
            "{SCIP_TYPESCRIPT_VERSION}.{}.tmp",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)
            .map_err(|err| format!("cannot create {}: {err}", tmp.display()))?;
        let installed = installer
            .install(&self.store(), &tmp, &Self::package())
            .and_then(|()| {
                if tmp.join(BIN).is_file() {
                    Ok(())
                } else {
                    Err(format!("the install made no `{BIN}`"))
                }
            })
            .and_then(|()| match std::fs::rename(&tmp, &dir) {
                Ok(()) => Ok(()),
                // Another process fetched it first.
                Err(_) if dir.join(BIN).is_file() => Ok(()),
                Err(err) => Err(format!(
                    "cannot move the install to {}: {err}",
                    dir.display()
                )),
            });
        let _ = std::fs::remove_dir_all(&tmp);
        installed.map(|()| dir.join(BIN))
    }

    /// The indexer when the repo has none and `PATH` has none: the fetched copy, or a new
    /// fetch when the policy says [`FetchPolicy::Always`]. Never asks.
    pub(super) fn indexer(&self, installer: &dyn ToolInstaller) -> Option<PathBuf> {
        if let Some(bin) = self.installed() {
            return Some(bin);
        }
        if self.policy != FetchPolicy::Always {
            return None;
        }
        self.fetch(installer)
            .inspect_err(|err| tracing::warn!("cannot fetch scip-typescript: {err}"))
            .ok()
    }

    /// The TypeScript projects of a trusted repo that have a `node_modules` but no
    /// `scip-typescript` in it or on `PATH`: the ones the fetched copy would index.
    pub fn projects_needing_fetch(workspace_root: &Path) -> Vec<String> {
        if !RepoTrust::is_trusted(workspace_root)
            || IndexSkip::skips_language(IndexLanguage::Typescript)
        {
            return Vec::new();
        }
        ScipHelpers::ts_projects(workspace_root)
            .into_iter()
            .filter(|project| {
                let dir = workspace_root.join(project);
                WorktreeIndexHelpers::has_modules(workspace_root, project)
                    && ScipHelpers::bundled_ts_indexer(workspace_root, &dir).is_none()
                    && ScipHelpers::repo_or_path_indexer(workspace_root, &dir).is_none()
            })
            .collect()
    }

    /// The Python projects of a trusted repo that have no `scip-python` on `PATH` or
    /// fetched: the ones the fetched copy would index.
    pub fn python_projects_needing_fetch(workspace_root: &Path) -> Vec<String> {
        LangIndexers::python_projects_needing_fetch(workspace_root)
    }

    /// The Go modules of a trusted repo with `go` but no `scip-go` on `PATH`, in
    /// `~/go/bin` or fetched: the ones the fetched copy would index.
    pub fn go_modules_needing_fetch(workspace_root: &Path) -> Vec<String> {
        LangIndexers::go_modules_needing_fetch(workspace_root)
    }

    /// The indexers the code of `workspace_root` needs (the ones `connor check` would
    /// run), each with the program found or the fix. Lookups only: no indexer runs,
    /// nothing is fetched or asked, and trust is not needed; only a trusted repo's
    /// toolchain is asked for its `std` sources (#895).
    pub fn needs(workspace_root: &Path) -> Vec<IndexerNeed> {
        let mut out = Vec::new();
        if workspace_root.join("Cargo.toml").exists() {
            let found = if IndexSkip::skips_language(IndexLanguage::Rust) {
                Err(IndexError::skipped(&IndexerKind::Rust))
            } else {
                RustAnalyzer::lookup()
                    .ok_or_else(|| IndexError::no_rust_analyzer(None))
                    .and_then(|program| {
                        // `rustc` runs the toolchain the repo names: only when trusted.
                        if RepoTrust::is_trusted(workspace_root) {
                            RustSources::lookup(workspace_root).require()?;
                        }
                        Ok(program)
                    })
            };
            out.push(IndexerNeed::of(IndexLanguage::Rust, ".", found));
        }
        for project in ScipHelpers::ts_projects(workspace_root) {
            let found = if IndexSkip::skips_language(IndexLanguage::Typescript) {
                Err(IndexError::skipped(&IndexerKind::Ts {
                    project: project.clone(),
                }))
            } else {
                let dir = workspace_root.join(&project);
                ScipHelpers::bundled_ts_indexer(workspace_root, &dir)
                    .or_else(|| ScipHelpers::repo_or_path_indexer(workspace_root, &dir))
                    .or_else(|| {
                        WorktreeIndexHelpers::has_modules(workspace_root, &project)
                            .then(|| Self::global()?.installed())
                            .flatten()
                    })
                    .ok_or_else(|| {
                        WorktreeIndexHelpers::missing_ts_indexer(workspace_root, &project)
                    })
            };
            out.push(IndexerNeed::of(IndexLanguage::Typescript, &project, found));
        }
        let (python, go) = LangIndexers::projects(workspace_root);
        let python = python
            .into_iter()
            .map(|project| IndexerKind::Python { project });
        let go = go.into_iter().map(|module| IndexerKind::Go { module });
        for kind in python.chain(go) {
            let language = IndexLanguage::of(&kind);
            let found = if IndexSkip::skips_language(language) {
                Err(IndexError::skipped(&kind))
            } else {
                LangIndexers::lookup(&kind)
            };
            let (IndexerKind::Python { project } | IndexerKind::Go { module: project }) = &kind
            else {
                continue;
            };
            out.push(IndexerNeed::of(language, project, found));
        }
        out
    }

    /// The terminal offer, at most once: when the policy is [`FetchPolicy::Ask`], no copy
    /// is fetched, the user has not said no before, and `projects` need one. `ask` shows
    /// the question and returns the answer. `None` when nothing was asked.
    pub fn offer(
        &self,
        projects: &[String],
        ask: &mut dyn FnMut(&str) -> bool,
        installer: &dyn ToolInstaller,
    ) -> Option<FetchOutcome> {
        if self.policy != FetchPolicy::Ask
            || projects.is_empty()
            || self.installed().is_some()
            || self.declined()
        {
            return None;
        }
        let names: Vec<String> = projects.iter().map(|p| format!("`{p}`")).collect();
        let question = format!(
            "scip-typescript is not installed for {}, so Connor cannot index that TypeScript code.\nDownload {} and a pinned Bun to run it (about 45 MB, no Node needed) once into ~/{TOOLS_DIR}/{SCIP_TYPESCRIPT_VERSION} (used for every repo; nothing in the repo changes)? [y/N] ",
            names.join(", "),
            Self::package()
        );
        if !ask(&question) {
            return Some(match self.decline() {
                Ok(()) => FetchOutcome::Declined,
                Err(err) => FetchOutcome::Failed(err),
            });
        }
        Some(match self.fetch(installer) {
            Ok(bin) => FetchOutcome::Fetched(bin),
            Err(err) => FetchOutcome::Failed(err),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::scope::TestRepo;

    /// Writes the program where Bun would, and counts its calls. No network.
    #[derive(Default)]
    struct FakeInstaller {
        calls: Cell<u32>,
        fail: bool,
    }

    impl ToolInstaller for FakeInstaller {
        fn install(&self, _store: &ToolStore, prefix: &Path, package: &str) -> Result<(), String> {
            self.calls.set(self.calls.get() + 1);
            assert_eq!(
                package,
                format!("@sourcegraph/scip-typescript@{SCIP_TYPESCRIPT_VERSION}")
            );
            if self.fail {
                return Err("offline".to_string());
            }
            let bin = prefix.join(BIN);
            std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
            std::fs::write(bin, "#!/bin/sh\n").unwrap();
            Ok(())
        }
    }

    fn projects() -> Vec<String> {
        vec!["web".to_string()]
    }

    #[test]
    fn a_fetch_lands_in_the_tools_folder_of_the_pinned_version() {
        let home = TestRepo::new("tools-home");
        let tools = ScipTools::new(&home, FetchPolicy::Ask);
        assert_eq!(tools.installed(), None);
        let installer = FakeInstaller::default();
        let bin = tools.fetch(&installer).unwrap();
        assert_eq!(
            bin,
            home.join(format!(
                ".connor/tools/scip-typescript/{SCIP_TYPESCRIPT_VERSION}/node_modules/.bin/scip-typescript"
            ))
        );
        assert_eq!(tools.installed(), Some(bin.clone()));
        // Found, not fetched again; no temp folder is left.
        assert_eq!(tools.fetch(&installer).unwrap(), bin);
        assert_eq!(installer.calls.get(), 1);
        let left: Vec<_> = std::fs::read_dir(home.join(TOOLS_DIR))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(left, [SCIP_TYPESCRIPT_VERSION]);
    }

    #[test]
    fn a_failed_install_leaves_nothing_usable() {
        let home = TestRepo::new("tools-fail");
        let tools = ScipTools::new(&home, FetchPolicy::Always);
        let installer = FakeInstaller {
            fail: true,
            ..FakeInstaller::default()
        };
        assert!(tools.fetch(&installer).unwrap_err().contains("offline"));
        assert_eq!(tools.installed(), None);
        assert!(!tools.dir().exists());
        assert_eq!(tools.indexer(&installer), None);
    }

    #[test]
    fn without_a_yes_nothing_is_downloaded() {
        let home = TestRepo::new("tools-noninteractive");
        let installer = FakeInstaller::default();
        for policy in [FetchPolicy::Ask, FetchPolicy::Never] {
            let tools = ScipTools::new(&home, policy);
            assert_eq!(tools.indexer(&installer), None, "{policy:?}");
        }
        assert_eq!(installer.calls.get(), 0);
        let never = ScipTools::new(&home, FetchPolicy::Never);
        let mut asked = false;
        let outcome = never.offer(
            &projects(),
            &mut |_| {
                asked = true;
                true
            },
            &installer,
        );
        assert_eq!(outcome, None);
        assert!(!asked, "`tools.fetch: off` asks nothing");
        assert!(!home.join(".connor").exists());
        // An explicit yes (`--fetch-tools`, `tools.fetch: on`) fetches without asking.
        let always = ScipTools::new(&home, FetchPolicy::Always);
        assert!(always.indexer(&installer).is_some());
        assert_eq!(installer.calls.get(), 1);
    }

    #[test]
    fn the_terminal_asks_once_and_remembers_a_no() {
        let home = TestRepo::new("tools-prompt");
        let tools = ScipTools::new(&home, FetchPolicy::Ask);
        let installer = FakeInstaller::default();
        let mut questions = Vec::new();
        let outcome = tools.offer(
            &projects(),
            &mut |q| {
                questions.push(q.to_string());
                false
            },
            &installer,
        );
        assert_eq!(outcome, Some(FetchOutcome::Declined));
        assert!(questions[0].contains("`web`"), "{}", questions[0]);
        assert!(questions[0].contains("[y/N]"));
        // Asked no more after a no.
        let again = tools.offer(&projects(), &mut |_| panic!("asked twice"), &installer);
        assert_eq!(again, None);
        assert_eq!(installer.calls.get(), 0);
        assert!(tools.declined());
    }

    #[test]
    fn a_yes_fetches_and_later_runs_do_not_ask() {
        let home = TestRepo::new("tools-yes");
        let tools = ScipTools::new(&home, FetchPolicy::Ask);
        let installer = FakeInstaller::default();
        let outcome = tools.offer(&projects(), &mut |_| true, &installer);
        let Some(FetchOutcome::Fetched(bin)) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(bin.is_file());
        assert_eq!(tools.indexer(&installer), Some(bin));
        let again = tools.offer(&projects(), &mut |_| panic!("asked again"), &installer);
        assert_eq!(again, None);
        assert_eq!(installer.calls.get(), 1);
        // Nothing to ask about: no project needs it.
        let fresh = TestRepo::new("tools-none");
        let none = ScipTools::new(&fresh, FetchPolicy::Ask);
        assert_eq!(none.offer(&[], &mut |_| panic!("asked"), &installer), None);
    }

    #[test]
    fn needs_lists_each_indexer_with_its_fix_and_changes_nothing() {
        let repo = TestRepo::new("tools-needs");
        std::fs::write(repo.join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::create_dir_all(repo.join("web")).unwrap();
        std::fs::write(repo.join("web/tsconfig.json"), "{}").unwrap();
        std::fs::write(repo.join("web/package.json"), "{}").unwrap();
        let needs = ScipTools::needs(&repo);
        assert_eq!(needs.len(), 2, "{needs:?}");
        assert_eq!(needs[0].language, IndexLanguage::Rust);
        assert_eq!(
            needs[0].program.is_some(),
            which::which("rust-analyzer").is_ok()
        );
        let ts = &needs[1];
        assert_eq!(
            (ts.language, ts.project.as_str()),
            (IndexLanguage::Typescript, "web")
        );
        if which::which("scip-typescript").is_err() {
            // No `node_modules`: the fix is to install them, not a fetch.
            assert_eq!(ts.program, None);
            assert_eq!(ts.fix.install, ["cd web && npm ci"]);
            assert!(ts.reason.as_deref().unwrap().contains("web/node_modules"));
        }
        // The repo's own copy is found without running it.
        let bin = repo.join("web/node_modules/.bin/scip-typescript");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, "#!/bin/sh\nexit 1\n").unwrap();
        assert_eq!(ScipTools::needs(&repo)[1].program, Some(bin));
        assert!(!repo.join(".connor-cache").exists());
    }

    /// Serves one gzip program for any URL. No network.
    struct GzDownloader(Cell<u32>);

    impl Downloader for GzDownloader {
        fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
            self.0.set(self.0.get() + 1);
            Ok(Self::archive())
        }
    }

    impl GzDownloader {
        fn archive() -> Vec<u8> {
            use std::io::Write;
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            gz.write_all(b"#!/bin/sh\n").unwrap();
            gz.finish().unwrap()
        }

        fn tool() -> PinnedTool {
            use sha2::Digest;
            let sha: String = sha2::Sha256::digest(Self::archive())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .concat();
            let asset = crate::tools::ToolAsset {
                target: Box::leak(PinnedTool::current_target().into_boxed_str()),
                url: "https://example.invalid/demo.gz",
                sha256: Box::leak(sha.into_boxed_str()),
                kind: crate::tools::ArchiveKind::Gz,
                bin: "demo",
            };
            PinnedTool {
                name: "demo",
                version: "1.0",
                assets: Box::leak(vec![asset].into_boxed_slice()),
            }
        }
    }

    #[test]
    fn a_pinned_binary_is_offered_once_and_fetched_only_on_a_yes() {
        let home = TestRepo::new("tools-pinned");
        let tool = GzDownloader::tool();
        let downloader = GzDownloader(Cell::new(0));
        let ask = ScipTools::new(&home, FetchPolicy::Ask);
        // Not needed, or not in a terminal policy: nothing is asked or fetched.
        assert_eq!(
            ask.offer_pinned(&tool, None, &mut |_| panic!("asked"), &downloader),
            None
        );
        let never = ScipTools::new(&home, FetchPolicy::Never);
        assert_eq!(
            never.offer_pinned(&tool, Some("needed"), &mut |_| panic!("asked"), &downloader),
            None
        );
        assert_eq!(ask.pinned(&tool), None, "Ask never fetches without a yes");
        assert_eq!(downloader.0.get(), 0);
        // A no is remembered.
        let mut question = String::new();
        let outcome = ask.offer_pinned(
            &tool,
            Some("demo is missing."),
            &mut |q| {
                question = q.to_string();
                false
            },
            &downloader,
        );
        assert_eq!(outcome, Some(FetchOutcome::Declined));
        assert!(
            question.starts_with("demo is missing.\nDownload demo 1.0 once into "),
            "{question}"
        );
        assert!(question.ends_with("[y/N] "));
        assert_eq!(
            ask.offer_pinned(
                &tool,
                Some("x"),
                &mut |_| panic!("asked twice"),
                &downloader
            ),
            None
        );
        // A yes in another home fetches it; later runs find it without asking.
        let fresh = TestRepo::new("tools-pinned-yes");
        let yes = ScipTools::new(&fresh, FetchPolicy::Ask);
        let Some(FetchOutcome::Fetched(bin)) =
            yes.offer_pinned(&tool, Some("x"), &mut |_| true, &downloader)
        else {
            panic!("not fetched");
        };
        assert_eq!(bin, fresh.join(".connor/tools/demo/1.0/demo"));
        assert_eq!(yes.pinned(&tool), Some(bin));
        assert_eq!(downloader.0.get(), 1);
    }

    #[test]
    fn the_bundled_store_is_the_tools_folder_beside_the_executable() {
        let dir = TestRepo::new("tools-bundled");
        let exe = dir.join("connor");
        std::fs::write(&exe, "").unwrap();
        assert!(Bundled::beside(&exe).is_none(), "no tools folder");
        std::fs::create_dir_all(dir.join("tools")).unwrap();
        let store = Bundled::beside(&exe).unwrap();
        assert_eq!(store.root(), dir.join("tools"));
        // A release bundle is laid out like ~/.connor/tools.
        let program = store.dir(&RUST_ANALYZER).join("rust-analyzer");
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "").unwrap();
        if RUST_ANALYZER.asset().is_some() {
            assert_eq!(RUST_ANALYZER.installed(&store), Some(program));
        }
        // The test binary has no bundle beside it.
        assert!(Bundled::store().is_none());
    }

    #[test]
    fn skip_index_names_parse() {
        assert_eq!(
            IndexSkip::parse_list("typescript, rust,,"),
            (
                vec![IndexLanguage::Typescript, IndexLanguage::Rust],
                Vec::new()
            )
        );
        assert_eq!(
            IndexSkip::parse_list("ts,go,py,java"),
            (
                vec![
                    IndexLanguage::Typescript,
                    IndexLanguage::Go,
                    IndexLanguage::Python
                ],
                vec!["java".to_string()]
            )
        );
        assert_eq!(IndexLanguage::of_label("go tools"), IndexLanguage::Go);
        assert_eq!(IndexLanguage::of_label("python ."), IndexLanguage::Python);
        assert_eq!(
            IndexLanguage::of_label("ts apps/web"),
            IndexLanguage::Typescript
        );
        assert_eq!(IndexLanguage::of_label("rust").name(), "rust");
    }

    #[test]
    fn the_setting_names_the_policy() {
        assert_eq!(FetchPolicy::from_setting(Some("on")), FetchPolicy::Always);
        assert_eq!(FetchPolicy::from_setting(Some("off")), FetchPolicy::Never);
        assert_eq!(FetchPolicy::from_setting(Some("ask")), FetchPolicy::Ask);
        assert_eq!(FetchPolicy::from_setting(None), FetchPolicy::Ask);
        assert!(ScipTools::install_command().starts_with(
            "npm install --prefix ~/.connor/tools/scip-typescript/0.4.0 @sourcegraph/scip-typescript@0.4.0"
        ));
    }
}
