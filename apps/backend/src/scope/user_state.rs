//! Where the user's session data of a repo lives: `~/.connor/repos/<repo>/` (#910).
//!
//! Thread logs, queues, attachments, feedback, history and the per-repo caches of the user
//! are kept in the home folder, so they outlive the checkout. `<repo>` is the folder name of
//! the main checkout and a hash of its path; the linked git worktrees of a repo share it.
//! `<checkout>/.connor-state/` keeps only what belongs to the checkout: thread worktrees,
//! writer locks, change requests and the repo id. The id finds the data again after the
//! checkout was moved.
//!
//! Without a home folder (`HOME` is not set) the data stays in `.connor-state/`.

use std::fs::File;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::state_move::{StateMove, StateMover};
use super::{AtomicFile, RepoTrust, ScopeHelpers, TestRepo};

/// Folder in the home folder with one folder per repo.
const REPOS_DIR: &str = ".connor/repos";
/// State that belongs to the checkout, repo-relative.
const CHECKOUT_DIR: &str = ".connor-state";
/// In [`CHECKOUT_DIR`]: the id that ties the checkout to its folder in the home folder.
const ID_FILE: &str = "repo-id";
/// In the repo's home folder: which checkout it belongs to.
const RECORD_FILE: &str = "repo.json";
/// In [`REPOS_DIR`]: held while a repo's folder is made, moved or filled.
const LOCK_FILE: &str = ".lock";
/// Characters of the checkout's folder name in the folder name.
const MAX_SLUG: usize = 40;
/// Characters of the path hash in the folder name.
const HASH_CHARS: usize = 12;

/// Which checkout a repo's folder belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RepoRecord {
    /// The main checkout.
    path: PathBuf,
    /// The same id as in the checkout's `.connor-state/repo-id`.
    id: String,
}

/// One folder under `~/.connor/repos`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedRepo {
    /// The folder name; [`UserState::remove_repo`] takes it.
    pub name: String,
    /// `None` when the folder has no readable record.
    pub path: Option<PathBuf>,
    pub bytes: u64,
}

impl SavedRepo {
    /// The checkout is still there.
    pub fn in_use(&self) -> bool {
        self.path.as_deref().is_some_and(Path::is_dir)
    }
}

pub struct UserState;

impl UserState {
    /// The session data folder of the repo of `root` (the main checkout or a linked
    /// worktree). Makes nothing.
    pub fn dir(root: &Path) -> PathBuf {
        let main = RepoTrust::main_root(root);
        match Self::base(&main) {
            Some(base) => base.join(Self::key(&main)),
            None => main.join(CHECKOUT_DIR),
        }
    }

    /// `<main checkout>/.connor-state`: the state that stays with the checkout. Makes
    /// nothing.
    pub fn checkout_dir(root: &Path) -> PathBuf {
        RepoTrust::main_root(root).join(CHECKOUT_DIR)
    }

    /// The folder that holds the session data of every repo; agents never write in it.
    pub fn repos_dir(root: &Path) -> Option<PathBuf> {
        Self::base(&RepoTrust::main_root(root))
    }

    /// True when `path` is in the session data of any repo, also through a symlink.
    pub fn holds(root: &Path, path: &Path) -> bool {
        let Some(base) = Self::repos_dir(root) else {
            return false;
        };
        let real = |path: &Path| {
            path.ancestors()
                .find_map(|dir| {
                    let rest = path.strip_prefix(dir).ok()?;
                    Some(dir.canonicalize().ok()?.join(rest))
                })
                .unwrap_or_else(|| path.to_path_buf())
        };
        path.starts_with(&base) || real(path).starts_with(real(&base))
    }

    /// Makes both folders of the repo, tied by one id, and returns the session data folder.
    /// `.connor-state` gets a `.gitignore`, so it stays out of `git status` also in a repo
    /// that does not ignore it.
    pub fn ensure(root: &Path) -> std::io::Result<PathBuf> {
        let main = RepoTrust::main_root(root);
        Self::ensure_checkout_dir(&main)?;
        let Some(base) = Self::base(&main) else {
            return Ok(main.join(CHECKOUT_DIR));
        };
        let dir = base.join(Self::key(&main));
        if Self::record(&dir).is_none() || Self::id(&main).is_none() {
            let _lock = Self::lock(&base)?;
            Self::register(&main, &dir)?;
        }
        Ok(dir)
    }

    /// Run once when a command that uses session data starts: finds the data of a checkout
    /// that was moved, and moves the data older versions kept in `.connor-state` (of the
    /// main checkout and of `root`) to the home folder. Safe to stop and to run in two
    /// processes; never overwrites a file. Does nothing for a repo without session data.
    pub fn prepare(root: &Path) -> std::io::Result<StateMove> {
        let main = RepoTrust::main_root(root);
        let mut report = StateMove::default();
        let Some(base) = Self::base(&main) else {
            return Ok(report);
        };
        let dir = base.join(Self::key(&main));
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let mut sources = vec![main.join(CHECKOUT_DIR)];
        if root != main {
            sources.push(root.join(CHECKOUT_DIR));
        }
        sources.retain(|source| source.is_dir());
        if sources.is_empty() && !dir.is_dir() {
            return Ok(report);
        }
        let _lock = Self::lock(&base)?;
        Self::settle(&main, &base)?;
        for source in &sources {
            StateMover { source, dest: &dir }.run(&mut report);
        }
        if dir.is_dir() {
            Self::ensure_checkout_dir(&main)?;
            Self::register(&main, &dir)?;
        }
        Ok(report)
    }

    /// Every repo with session data in the home folder, by name.
    pub fn saved_repos() -> Vec<SavedRepo> {
        Self::home().map_or_else(Vec::new, |home| Self::saved_in(&home.join(REPOS_DIR)))
    }

    /// Deletes the session data `name`. Refuses the data of a checkout that is still there
    /// unless `force`.
    pub fn remove_repo(name: &str, force: bool) -> Result<SavedRepo, String> {
        let base = Self::home()
            .ok_or("cannot find the home folder (HOME is not set)")?
            .join(REPOS_DIR);
        let saved = Self::saved_in(&base)
            .into_iter()
            .find(|repo| repo.name == name)
            .ok_or_else(|| format!("no session data `{name}`; see `connor state list`"))?;
        if let (true, false, Some(path)) = (saved.in_use(), force, &saved.path) {
            return Err(format!(
                "`{name}` belongs to {}, which still exists; close Connor there and pass `--force` to delete its threads",
                path.display()
            ));
        }
        let io = |err: std::io::Error| format!("cannot delete `{name}`: {err}");
        let _lock = Self::lock(&base).map_err(io)?;
        std::fs::remove_dir_all(base.join(name)).map_err(io)?;
        Ok(saved)
    }

    fn saved_in(base: &Path) -> Vec<SavedRepo> {
        let mut repos: Vec<SavedRepo> = Self::folders(base)
            .into_iter()
            .filter_map(|dir| {
                Some(SavedRepo {
                    name: dir.file_name()?.to_str()?.to_string(),
                    path: Self::record(&dir).map(|record| record.path),
                    bytes: Self::size(&dir),
                })
            })
            .collect();
        repos.sort_by(|a, b| a.name.cmp(&b.name));
        repos
    }

    fn size(dir: &Path) -> u64 {
        ignore::WalkBuilder::new(dir)
            .standard_filters(false)
            .build()
            .flatten()
            .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
            .filter_map(|entry| entry.metadata().ok())
            .map(|meta| meta.len())
            .sum()
    }

    fn home() -> Option<PathBuf> {
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
    }

    /// The repos folder for the checkout `main`. A [`TestRepo`] of this process has a home
    /// folder of its own, so a test never writes in the real one.
    fn base(main: &Path) -> Option<PathBuf> {
        TestRepo::home_of(main)
            .or_else(Self::home)
            .map(|home| home.join(REPOS_DIR))
    }

    fn key(main: &Path) -> String {
        let slug: String = main
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
            .chars()
            .take(MAX_SLUG)
            .map(|c| match c {
                'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => c,
                _ => '-',
            })
            .collect();
        let hash = ScopeHelpers::sha256_hex(&main.to_string_lossy());
        format!("{slug}-{}", &hash[..HASH_CHARS])
    }

    /// Ties the checkout to its folder again when their ids differ: the checkout was moved
    /// here, or it is a copy of another one. The caller holds the lock.
    fn settle(main: &Path, base: &Path) -> std::io::Result<()> {
        let Some(id) = Self::id(main) else {
            return Ok(());
        };
        let dir = base.join(Self::key(main));
        let own = Self::record(&dir);
        if own.as_ref().is_some_and(|record| record.id == id) {
            return Ok(());
        }
        let other = Self::folders(base)
            .into_iter()
            .filter_map(|folder| Self::record(&folder).map(|record| (folder, record)))
            .find(|(_, record)| record.id == id);
        let Some((folder, record)) = other else {
            // An id this home folder does not know: the path decides.
            return match own {
                Some(_) => Self::write_record(main, &dir, id),
                None => Ok(()),
            };
        };
        if Self::id(&record.path).is_some_and(|theirs| theirs == id) {
            // The first checkout is still there, so this one is a copy with its own data.
            return Self::write_id(main, &own.map_or_else(Self::new_id, |own| own.id));
        }
        if dir.exists() {
            // The data of another repo that was here before; its own id finds it.
            std::fs::rename(
                &dir,
                base.join(format!("{}-{}", Self::key(main), Self::new_id())),
            )?;
        }
        std::fs::rename(&folder, &dir)?;
        Self::write_record(main, &dir, id)
    }

    /// Writes the record and the checkout's id where one is missing. The caller holds the
    /// lock.
    fn register(main: &Path, dir: &Path) -> std::io::Result<()> {
        let record = Self::record(dir);
        let id = match (&record, Self::id(main)) {
            (Some(record), None) => {
                Self::write_id(main, &record.id)?;
                return Ok(());
            }
            (Some(_), Some(_)) => return Ok(()),
            (None, Some(id)) => id,
            (None, None) => {
                let id = Self::new_id();
                Self::write_id(main, &id)?;
                id
            }
        };
        Self::write_record(main, dir, id)
    }

    fn ensure_checkout_dir(main: &Path) -> std::io::Result<()> {
        let dir = main.join(CHECKOUT_DIR);
        std::fs::create_dir_all(&dir)?;
        let ignore = dir.join(".gitignore");
        if ignore.exists() {
            return Ok(());
        }
        std::fs::write(&ignore, "*\n")
    }

    fn new_id() -> String {
        uuid::Uuid::new_v4().simple().to_string()
    }

    fn id(main: &Path) -> Option<String> {
        let text = std::fs::read_to_string(main.join(CHECKOUT_DIR).join(ID_FILE)).ok()?;
        Some(text.trim().to_string()).filter(|id| !id.is_empty())
    }

    fn write_id(main: &Path, id: &str) -> std::io::Result<()> {
        AtomicFile::write(&main.join(CHECKOUT_DIR).join(ID_FILE), id.as_bytes())
    }

    fn record(dir: &Path) -> Option<RepoRecord> {
        let bytes = std::fs::read(dir.join(RECORD_FILE)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write_record(main: &Path, dir: &Path, id: String) -> std::io::Result<()> {
        let record = RepoRecord {
            path: main.to_path_buf(),
            id,
        };
        let bytes = serde_json::to_vec_pretty(&record).map_err(std::io::Error::other)?;
        AtomicFile::write(&dir.join(RECORD_FILE), &bytes)
    }

    fn folders(base: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(base)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect()
    }

    /// Makes the repos folder `base` for this user only: the logs hold what the agent read.
    pub fn make_repos_dir(base: &Path) -> std::io::Result<()> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(base)
    }

    /// Waits for the lock of the repos folder.
    fn lock(base: &Path) -> std::io::Result<File> {
        Self::make_repos_dir(base)?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(base.join(LOCK_FILE))?;
        file.lock()?;
        Ok(file)
    }
}

#[cfg(test)]
#[path = "user_state_tests.rs"]
mod tests;
