//! What each git worktree of the repo is for now (#1013): its pull request, uncommitted
//! changes, who uses it and its size; and the removal of those that are done. Nothing is
//! removed without the caller's call per worktree, and a branch is never deleted.

mod usage;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::agent::forge::{BranchPrs, Gh};
use crate::agent::store::{StoreError, ThreadHeader, ThreadLock, ThreadStore};
use crate::agent::worktree::WorktreeHelpers;
use crate::agent::worktrees::checkouts::Checkout;

use usage::{Machine, Worker};

/// Worktrees looked at at the same time.
const WORKERS: usize = 8;
/// Tools mark a folder they can make again with this file (<https://bford.info/cachedir/>).
const CACHE_MARK: &str = "CACHEDIR.TAG";

/// The pull request of a worktree's branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrState {
    /// Merged into the default branch at the worktree's commit.
    Merged(u64),
    /// Merged, but the worktree has another commit or it went to another branch.
    MergedOther(u64),
    Open(u64),
    Closed(u64),
    NoPr,
    /// GitHub did not say.
    Unknown,
}

impl PrState {
    fn of(branch: &str, head: &str, found: &BranchPrs) -> Self {
        if let Some(pr) = found.prs.iter().find(|pr| pr.merged_at(branch, head)) {
            return Self::Merged(pr.number);
        }
        let mut own = found.prs.iter().filter(|pr| pr.branch == branch);
        if let Some(pr) = own.clone().find(|pr| pr.open) {
            return Self::Open(pr.number);
        }
        match own.next() {
            Some(pr) if pr.merged => Self::MergedOther(pr.number),
            Some(pr) => Self::Closed(pr.number),
            None if found.complete => Self::NoPr,
            None => Self::Unknown,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Merged(n) => format!("merged #{n}"),
            Self::MergedOther(n) => format!("merged #{n}, other commit"),
            Self::Open(n) => format!("open #{n}"),
            Self::Closed(n) => format!("closed #{n}"),
            Self::NoPr => "no PR".to_string(),
            Self::Unknown => "unknown".to_string(),
        }
    }
}

/// Why a worktree stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Keep {
    Foreign,
    Locked,
    InUse,
    Nested,
    Uncommitted,
    Detached,
    NotMerged,
    Unreadable,
}

impl Keep {
    pub fn label(self) -> &'static str {
        match self {
            Self::Foreign => "not made by Connor (--all includes them)",
            Self::Locked => "locked",
            Self::InUse => "in use",
            Self::Nested => "another worktree is in it",
            Self::Uncommitted => "uncommitted changes",
            Self::Detached => "no branch",
            Self::NotMerged => "not merged at this commit",
            Self::Unreadable => "git cannot read it",
        }
    }
}

/// A linked worktree and what is known of it.
#[derive(Clone, Debug)]
pub struct TrackedWorktree {
    pub checkout: Checkout,
    pub pr: PrState,
    /// The folder is gone; git still lists it.
    pub missing: bool,
    /// The process of its lock is gone.
    pub dead_lock: bool,
    /// Who uses it, for people.
    pub in_use: Option<String>,
    /// Another checkout in its folder, which a removal would delete too.
    pub nested: Option<PathBuf>,
    pub uncommitted: usize,
    /// Ignored files that a removal deletes, without the build folders.
    pub ignored: Vec<String>,
    /// Ignored folders with a cache mark (`target/`).
    pub builds: Vec<PathBuf>,
    /// Bytes on disk; `None` = not measured.
    pub bytes: Option<u64>,
    pub build_bytes: Option<u64>,
    /// Its thread cannot make the folder again: the thread's branch has another name now.
    pub lost_branch: Option<String>,
    unreadable: bool,
}

impl TrackedWorktree {
    /// Why `connor worktree clean` keeps it; `None` = it can go.
    pub fn keep(&self, all: bool) -> Option<Keep> {
        let checks = [
            (!all && !self.checkout.is_connors(), Keep::Foreign),
            (
                self.checkout.locked.is_some() && !(self.missing && self.dead_lock),
                Keep::Locked,
            ),
            (self.in_use.is_some(), Keep::InUse),
            (self.nested.is_some(), Keep::Nested),
            (self.unreadable, Keep::Unreadable),
            (self.uncommitted > 0, Keep::Uncommitted),
            (self.checkout.branch.is_none(), Keep::Detached),
            (
                !self.missing && !matches!(self.pr, PrState::Merged(_)),
                Keep::NotMerged,
            ),
        ];
        checks.into_iter().find_map(|(hit, why)| hit.then_some(why))
    }

    /// Why its build folders stay; `None` = they can go.
    pub fn keep_builds(&self, all: bool) -> Option<Keep> {
        self.keep(all)
            .filter(|why| matches!(why, Keep::Foreign | Keep::Locked | Keep::InUse))
    }
}

/// The worktrees of a repo.
#[derive(Debug)]
pub struct Cleanup {
    /// The main checkout; it is never in `worktrees`.
    pub main: PathBuf,
    pub worktrees: Vec<TrackedWorktree>,
    /// Why no pull request is known.
    pub gh_error: Option<String>,
}

impl Cleanup {
    /// Looks at every linked worktree of the repo of `root`. Changes nothing.
    pub fn scan(root: &Path) -> Result<Self, String> {
        Self::scan_with(root, Gh::detect().map_err(|err| err.to_string()))
    }

    fn scan_with(root: &Path, gh: Result<Gh, String>) -> Result<Self, String> {
        let (main, checkouts) = Checkout::list(root).map_err(|err| err.to_string())?;
        let wanted: Vec<(&str, &str)> = checkouts
            .iter()
            .filter(|c| c.path.is_dir())
            .filter_map(|c| Some((c.branch.as_deref()?, c.head.as_str())))
            .collect();
        let threads = ThreadStore::new(&main)
            .list()
            .map_err(|err| err.to_string())?;
        let workers = Machine::workers();
        let (prs, worktrees) = std::thread::scope(|scope| {
            let prs = scope.spawn(|| {
                gh.and_then(|gh| {
                    BranchPrs::read(&gh, &main, &wanted).map_err(|err| err.to_string())
                })
            });
            let worktrees = Self::each(&checkouts, |checkout| {
                Self::look(&main, checkout, &threads, &workers)
            });
            let prs = prs
                .join()
                .unwrap_or_else(|_| Err("reading the pull requests failed".to_string()));
            (prs, worktrees)
        });
        let (prs, gh_error) = match prs {
            Ok(prs) => (prs, None),
            Err(err) => (BranchPrs::default(), Some(err)),
        };
        let worktrees = worktrees
            .into_iter()
            .map(|mut worktree| {
                let folder = std::slice::from_ref(&worktree.checkout.path);
                worktree.nested = Self::checkout_in(folder, &main, &checkouts);
                if let Some(branch) = &worktree.checkout.branch {
                    worktree.pr = PrState::of(branch, &worktree.checkout.head, &prs);
                }
                worktree
            })
            .collect();
        Ok(Self {
            main,
            worktrees,
            gh_error,
        })
    }

    /// All but the pull request.
    fn look(
        main: &Path,
        checkout: &Checkout,
        threads: &[ThreadHeader],
        workers: &Result<Vec<Worker>, String>,
    ) -> TrackedWorktree {
        let missing = !checkout.path.exists();
        let status = (!missing).then(|| checkout.status());
        let unreadable = matches!(status, Some(Err(_)));
        let status = status.and_then(Result::ok).unwrap_or_default();
        let (builds, ignored): (Vec<_>, Vec<_>) = status
            .ignored
            .into_iter()
            .partition(|path| Self::is_build(&checkout.path.join(path)));
        let builds: Vec<PathBuf> = builds.iter().map(|p| checkout.path.join(p)).collect();
        let in_use = match workers {
            _ if missing => None,
            Ok(workers) => Machine::worker_in(workers, &checkout.path),
            Err(err) => Some(format!("cannot say: {err}")),
        };
        let own = Self::threads_of(checkout, threads);
        let in_use = in_use.or_else(|| Self::lock_threads(main, &own).err());
        let lost_branch = own.iter().find_map(|thread| {
            let branch = &thread.worktree.as_ref()?.branch;
            let gone = WorktreeHelpers::rev_parse(main, &format!("refs/heads/{branch}")).is_err();
            gone.then(|| branch.clone())
        });
        let (bytes, build_bytes) = if missing {
            (Some(0), Some(0))
        } else {
            (
                Machine::disk(std::slice::from_ref(&checkout.path)),
                Machine::disk(&builds),
            )
        };
        TrackedWorktree {
            pr: PrState::Unknown,
            missing,
            dead_lock: checkout
                .locked
                .as_deref()
                .is_some_and(Machine::lock_is_dead),
            in_use,
            nested: None,
            uncommitted: status.uncommitted,
            ignored,
            builds,
            bytes,
            build_bytes,
            lost_branch,
            unreadable,
            checkout: checkout.clone(),
        }
    }

    /// A checkout of the repo, still on disk, strictly inside one of `folders`. Its files are
    /// git-ignored in the outer checkout, so `git status` and `git worktree remove` of that
    /// one do not see them.
    fn checkout_in(folders: &[PathBuf], main: &Path, checkouts: &[Checkout]) -> Option<PathBuf> {
        let real = |path: &Path| path.canonicalize().ok();
        let folders: Vec<PathBuf> = folders.iter().filter_map(|path| real(path)).collect();
        checkouts
            .iter()
            .map(|checkout| checkout.path.as_path())
            .chain([main])
            .find(|path| {
                real(path).is_some_and(|inner| {
                    folders
                        .iter()
                        .any(|outer| inner != *outer && inner.starts_with(outer))
                })
            })
            .map(Path::to_path_buf)
    }

    /// A real folder (not a link) with a cache mark.
    fn is_build(path: &Path) -> bool {
        // `path` ends with `/` for a folder, which would follow a link.
        let real: PathBuf = path.components().collect();
        real.symlink_metadata().is_ok_and(|meta| meta.is_dir()) && real.join(CACHE_MARK).is_file()
    }

    /// The threads that work in it: its own and those a lead delegated to the same folder.
    fn threads_of<'t>(checkout: &Checkout, threads: &'t [ThreadHeader]) -> Vec<&'t ThreadHeader> {
        if !checkout.is_connors() {
            return Vec::new();
        }
        let of = |thread: &&ThreadHeader| {
            thread
                .worktree
                .as_ref()
                .is_some_and(|own| checkout.path.ends_with(&own.path))
        };
        threads.iter().filter(of).collect()
    }

    /// Nobody opens the threads while the locks are held.
    fn lock_threads(main: &Path, threads: &[&ThreadHeader]) -> Result<Vec<ThreadLock>, String> {
        let store = ThreadStore::new(main);
        threads
            .iter()
            .map(|thread| {
                store.lock(&thread.id).map_err(|err| match err {
                    StoreError::Locked { .. } => "an open thread".to_string(),
                    err => format!("cannot say: {err}"),
                })
            })
            .collect()
    }

    /// Removes the worktree, or its entry when the folder is gone; the branch stays. Looks
    /// again first: an error when it changed since the scan.
    pub fn remove(&self, worktree: &TrackedWorktree, all: bool) -> Result<(), String> {
        let folder = std::slice::from_ref(&worktree.checkout.path);
        let _locks = self.still_free(worktree, folder)?;
        if let Some(why) = worktree.keep(all) {
            return Err(why.label().to_string());
        }
        let checkout = &worktree.checkout;
        if checkout.locked.is_some() {
            checkout.unlock(&self.main).map_err(|err| err.to_string())?;
        }
        checkout.remove(&self.main).map_err(|err| err.to_string())
    }

    /// Deletes the build folders and keeps the worktree.
    pub fn remove_builds(&self, worktree: &TrackedWorktree, all: bool) -> Result<(), String> {
        let _locks = self.still_free(worktree, &worktree.builds)?;
        if let Some(why) = worktree.keep_builds(all) {
            return Err(why.label().to_string());
        }
        for build in worktree.builds.iter().filter(|build| Self::is_build(build)) {
            std::fs::remove_dir_all(build)
                .map_err(|err| format!("cannot delete {}: {err}", build.display()))?;
        }
        Ok(())
    }

    /// The same commit, branch and lock as in the scan, nobody uses it, and no other checkout
    /// is in the `doomed` folders. Gives the locks of its threads, to hold during the removal.
    fn still_free(
        &self,
        worktree: &TrackedWorktree,
        doomed: &[PathBuf],
    ) -> Result<Vec<ThreadLock>, String> {
        let (main, now) = Checkout::list(&self.main).map_err(|err| err.to_string())?;
        if !now.contains(&worktree.checkout) || worktree.checkout.path.exists() == worktree.missing
        {
            return Err("it changed since the scan".to_string());
        }
        if let Some(inner) = Self::checkout_in(doomed, &main, &now) {
            return Err(format!("{}: {}", Keep::Nested.label(), inner.display()));
        }
        if !worktree.missing
            && let Some(who) = Machine::worker_in(&Machine::workers()?, &worktree.checkout.path)
        {
            return Err(format!("in use: {who}"));
        }
        let threads = ThreadStore::new(&self.main)
            .list()
            .map_err(|err| err.to_string())?;
        let own = Self::threads_of(&worktree.checkout, &threads);
        Self::lock_threads(&self.main, &own).map_err(|who| format!("in use: {who}"))
    }

    /// `f` of each item, some at the same time, in the order of `items`.
    fn each<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
        let next = AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            loop {
                let at = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(at) else {
                    return done;
                };
                done.push((at, f(item)));
            }
        };
        let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..WORKERS.min(items.len()))
                .map(|_| scope.spawn(work))
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| {
                    worker
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                })
                .collect()
        });
        done.sort_by_key(|(at, _)| *at);
        done.into_iter().map(|(_, result)| result).collect()
    }
}

#[cfg(all(test, unix))]
mod tests;
