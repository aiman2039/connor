//! Moves the session data that older versions kept in `<checkout>/.connor-state` to the
//! repo's folder in the home folder (#910).
//!
//! Each file moves on its own: it gets its new name first (a hard link, or a synced copy on
//! another disk) and loses the old one last, so a stop at any point leaves it in at least
//! one place and the next run goes on. A name that is taken is never overwritten: an equal
//! file is dropped, a different one stays in the checkout as `<name>.kept`.

use std::collections::BTreeSet;
use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::AtomicFile;

/// What moves. Everything else in `.connor-state` belongs to the checkout.
const MOVED: [&str; 11] = [
    "threads",
    "queues",
    "attachments",
    "forge",
    "feedback",
    "cli-quota",
    "tui-history.jsonl",
    "model-catalog.json",
    "schedules.json",
    "web.json",
    "web.legacy.json",
];
/// Folders whose entries are named after a thread.
const PER_THREAD: [&str; 4] = ["threads", "queues", "attachments", "forge"];
/// Suffix of a file that stays because its new name is taken by a different file.
const KEPT: &str = "kept";

/// What one move did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StateMove {
    /// Files moved.
    pub moved: usize,
    /// Files that stay in the checkout, under this new name: the home folder has another
    /// version.
    pub kept: Vec<PathBuf>,
    /// Threads open in another process; they move at a later start.
    pub busy: BTreeSet<String>,
    /// Files that could not move, with the reason; they are still in the checkout.
    pub failed: Vec<String>,
}

impl StateMove {
    /// One line for the user per thing that did not move.
    pub fn warnings(&self) -> Vec<String> {
        let kept = self.kept.iter().map(|path| {
            format!(
                "`~/.connor` already has another version of a session file; the old one is kept as {}",
                path.display()
            )
        });
        let busy = self.busy.iter().map(|id| {
            format!("thread `{id}` is open in an older Connor; close it, and the next start moves it to `~/.connor`")
        });
        let failed = self
            .failed
            .iter()
            .map(|reason| format!("session data not moved to `~/.connor`: {reason}"));
        kept.chain(busy).chain(failed).collect()
    }
}

/// The end of one file's move.
enum Moved {
    Yes,
    /// The same file was there already.
    Dropped,
    Kept(PathBuf),
}

/// One move from a checkout's `.connor-state` to the repo's folder in the home folder.
pub(super) struct StateMover<'a> {
    pub source: &'a Path,
    pub dest: &'a Path,
}

impl StateMover<'_> {
    pub fn run(&self, report: &mut StateMove) {
        for entry in MOVED {
            self.walk(Path::new(entry), report);
        }
    }

    fn walk(&self, rel: &Path, report: &mut StateMove) {
        let from = self.source.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&from) else {
            return;
        };
        if meta.is_dir() {
            match std::fs::read_dir(&from) {
                Ok(entries) => entries
                    .flatten()
                    .for_each(|entry| self.walk(&rel.join(entry.file_name()), report)),
                Err(err) => report.failed.push(format!("{}: {err}", from.display())),
            }
            // Only an empty folder goes.
            let _ = std::fs::remove_dir(&from);
        } else if meta.is_file() {
            if !Self::stays(rel) {
                self.file(rel, report);
            }
        } else {
            let reason = format!("{} is not a plain file or folder", from.display());
            report.failed.push(reason);
        }
    }

    /// Locks belong to the checkout; a temp file is a write that did not end.
    fn stays(rel: &Path) -> bool {
        rel.extension()
            .is_some_and(|ext| ext == "lock" || ext == "tmp" || ext == KEPT)
    }

    fn file(&self, rel: &Path, report: &mut StateMove) {
        let _held = match self.hold_thread(rel) {
            Ok(held) => held,
            Err(id) => {
                report.busy.insert(id);
                return;
            }
        };
        let from = self.source.join(rel);
        match Self::move_file(&from, &self.dest.join(rel)) {
            Ok(Moved::Yes) => report.moved += 1,
            Ok(Moved::Dropped) => {}
            Ok(Moved::Kept(path)) => report.kept.push(path),
            Err(err) => report.failed.push(format!("{}: {err}", from.display())),
        }
    }

    /// The writer lock of the thread `rel` belongs to, held while its file moves; `None`
    /// when it has none. `Err` with the thread id when another process has the thread open.
    fn hold_thread(&self, rel: &Path) -> Result<Option<File>, String> {
        let mut parts = rel.iter().map(|part| part.to_string_lossy());
        let (Some(folder), Some(name)) = (parts.next(), parts.next()) else {
            return Ok(None);
        };
        if !PER_THREAD.contains(&folder.as_ref()) {
            return Ok(None);
        }
        let id = name.split('.').next().unwrap_or_default();
        let lock = self.source.join("threads").join(format!("{id}.lock"));
        let Ok(file) = File::options().write(true).open(lock) else {
            return Ok(None);
        };
        match file.try_lock() {
            Err(TryLockError::WouldBlock) => Err(id.to_string()),
            _ => Ok(Some(file)),
        }
    }

    fn move_file(from: &Path, to: &Path) -> std::io::Result<Moved> {
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let placed = match std::fs::hard_link(from, to) {
            Err(err) if err.kind() != ErrorKind::AlreadyExists => Self::copy_new(from, to),
            linked => linked,
        };
        match placed {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::AlreadyExists => return Self::taken(from, to),
            Err(err) => return Err(err),
        }
        AtomicFile::sync_parent(to);
        std::fs::remove_file(from)?;
        Ok(Moved::Yes)
    }

    /// Copies to another disk: a temp file beside `to`, synced, then linked to its name.
    /// Fails when `to` exists.
    fn copy_new(from: &Path, to: &Path) -> std::io::Result<()> {
        let mut name = to.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{}.tmp", std::process::id()));
        let tmp = to.with_file_name(name);
        let copied = std::fs::copy(from, &tmp)
            .and_then(|_| std::fs::metadata(from)?.modified())
            .and_then(|modified| {
                let file = File::options().write(true).open(&tmp)?;
                // Old logs have no save time in them; lists use the file's.
                file.set_modified(modified)?;
                file.sync_all()
            })
            .and_then(|()| std::fs::hard_link(&tmp, to));
        let _ = std::fs::remove_file(&tmp);
        copied
    }

    /// `to` exists: drops an equal `from`, else keeps it under a free name beside it.
    fn taken(from: &Path, to: &Path) -> std::io::Result<Moved> {
        if std::fs::read(from)? == std::fs::read(to)? {
            std::fs::remove_file(from)?;
            return Ok(Moved::Dropped);
        }
        let name = from.file_name().unwrap_or_default().to_string_lossy();
        let mut n = 0;
        loop {
            let kept = match n {
                0 => from.with_file_name(format!("{name}.{KEPT}")),
                _ => from.with_file_name(format!("{name}.{n}.{KEPT}")),
            };
            match std::fs::hard_link(from, &kept) {
                Ok(()) => {
                    std::fs::remove_file(from)?;
                    return Ok(Moved::Kept(kept));
                }
                Err(err) if err.kind() == ErrorKind::AlreadyExists => n += 1,
                Err(err) => return Err(err),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_to_another_disk_keeps_the_time_and_never_overwrites() {
        let dir = crate::scope::TestRepo::new("state-copy");
        let (from, to) = (dir.join("a.jsonl"), dir.join("b.jsonl"));
        std::fs::write(&from, "a").unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let file = File::options().write(true).open(&from).unwrap();
        file.set_modified(time).unwrap();
        StateMover::copy_new(&from, &to).unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "a");
        assert_eq!(std::fs::metadata(&to).unwrap().modified().unwrap(), time);
        std::fs::write(&to, "b").unwrap();
        let err = StateMover::copy_new(&from, &to).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "b");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no temp file");
    }
}
