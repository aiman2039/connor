//! Crash-safe file replacement and the per-component lock around `.connor.jsonc` edits.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{ConnorFolderMeta, SaveConnorMetaInput, ScopeHelpers};
use crate::error::BackendError;

/// Writes a whole file so that a reader or a crash sees the old content or the new content,
/// never a mix.
pub struct AtomicFile;

impl AtomicFile {
    /// Replaces `path` with `contents`: temp file in the same folder, fsync, rename, fsync of
    /// the folder. Makes the parent folder when needed and keeps the mode of an existing file.
    pub fn write(path: &Path, contents: &[u8]) -> std::io::Result<()> {
        let dir = Self::parent(path);
        std::fs::create_dir_all(dir)?;
        let (tmp, file) = Self::create_temp(dir, path)?;
        let replaced = Self::fill(file, contents, path).and_then(|()| std::fs::rename(&tmp, path));
        if replaced.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        replaced?;
        Self::sync_dir(dir);
        Ok(())
    }

    /// Moves `tmp`, a finished file that another program wrote beside `path`, over `path`:
    /// fsync, rename, fsync of the folder.
    pub fn persist(tmp: &Path, path: &Path) -> std::io::Result<()> {
        File::options().write(true).open(tmp)?.sync_all()?;
        std::fs::rename(tmp, path)?;
        Self::sync_dir(Self::parent(path));
        Ok(())
    }

    fn parent(path: &Path) -> &Path {
        match path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        }
    }

    /// A new hidden file beside `path`. The name is unique per process and call, so two
    /// writers never share a temp file.
    fn create_temp(dir: &Path, path: &Path) -> std::io::Result<(PathBuf, File)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".{name}.{}.{id}.tmp", std::process::id()));
        let file = File::options().write(true).create_new(true).open(&tmp)?;
        Ok((tmp, file))
    }

    fn fill(mut file: File, contents: &[u8], path: &Path) -> std::io::Result<()> {
        file.write_all(contents)?;
        if let Ok(existing) = std::fs::metadata(path) {
            file.set_permissions(existing.permissions())?;
        }
        file.sync_all()
    }

    /// Makes the rename durable. It already took effect, and some file systems refuse to sync
    /// a folder, so a failure is only a warning.
    fn sync_dir(dir: &Path) {
        #[cfg(unix)]
        if let Err(err) = File::open(dir).and_then(|handle| handle.sync_all()) {
            tracing::warn!("cannot sync folder {}: {err}", dir.display());
        }
        #[cfg(not(unix))]
        let _ = dir;
    }
}

/// Exclusive right to edit one component's `.connor.jsonc`, across threads and processes.
/// Read, change and save through one lock so that no concurrent edit is lost. The lock ends
/// when the value is dropped, also after a crash. Do not hold it across an `.await`.
pub struct ConnorMetaLock {
    _file: File,
    workspace_root: PathBuf,
    folder: String,
}

impl ConnorMetaLock {
    /// Waits for the lock of `folder`. Refuses a folder outside the repo.
    pub fn acquire(workspace_root: &Path, folder: &str) -> Result<Self, BackendError> {
        ScopeHelpers::check_folder_in_repo(workspace_root, folder)?;
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        let path = Self::lock_path(workspace_root, &folder);
        let file = Self::open(&path).map_err(|source| BackendError::Io {
            path: path.display().to_string(),
            source,
        })?;
        file.lock().map_err(|source| BackendError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Ok(Self {
            _file: file,
            workspace_root: workspace_root.to_path_buf(),
            folder,
        })
    }

    pub fn read(&self) -> Result<Option<ConnorFolderMeta>, BackendError> {
        ScopeHelpers::read_connor_meta(&self.workspace_root, &self.folder)
    }

    pub fn save(&self, meta: &ConnorFolderMeta) -> Result<(), BackendError> {
        ScopeHelpers::save_connor_meta(&SaveConnorMetaInput {
            workspace_root: &self.workspace_root,
            folder: &self.folder,
            meta,
        })
    }

    /// In `.connor-state`, which is git-ignored, so component folders stay clean.
    fn lock_path(workspace_root: &Path, folder: &str) -> PathBuf {
        workspace_root
            .join(".connor-state/locks")
            .join(format!("meta-{}.lock", ScopeHelpers::sha256_hex(folder)))
    }

    fn open(path: &Path) -> std::io::Result<File> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn temp_root(name: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-atomic-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    #[test]
    fn write_replaces_the_file_and_leaves_no_temp_file() {
        let root = temp_root("write");
        let path = root.join("deep/f.json");
        AtomicFile::write(&path, b"one").unwrap();
        AtomicFile::write(&path, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        assert_eq!(names(&root.join("deep")), ["f.json"]);
    }

    #[test]
    fn persist_moves_the_finished_file_over_the_target() {
        let root = temp_root("persist");
        let tmp = root.join("f.tmp");
        let path = root.join("f.json");
        std::fs::write(&path, "old").unwrap();
        std::fs::write(&tmp, "new").unwrap();
        AtomicFile::persist(&tmp, &path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(names(&root), ["f.json"]);
        assert!(AtomicFile::persist(&tmp, &path).is_err(), "no temp file");
    }

    #[test]
    fn write_never_touches_the_old_file_in_place() {
        let root = temp_root("rename");
        let path = root.join("f.json");
        std::fs::write(&path, "old").unwrap();
        let mut old_reader = File::open(&path).unwrap();
        AtomicFile::write(&path, b"new").unwrap();
        let mut seen = String::new();
        old_reader.read_to_string(&mut seen).unwrap();
        assert_eq!(seen, "old", "the old file is replaced, not truncated");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn write_keeps_the_mode_of_an_existing_file() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root("mode");
        let path = root.join("f.json");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        AtomicFile::write(&path, b"new").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_failed_write_keeps_the_old_file_and_removes_the_temp_file() {
        let root = temp_root("fail");
        let path = root.join("taken");
        std::fs::create_dir_all(path.join("child")).unwrap();
        assert!(AtomicFile::write(&path, b"new").is_err(), "a full folder");
        assert!(path.join("child").is_dir());
        assert_eq!(names(&root), ["taken"]);
    }

    #[test]
    fn the_lock_makes_a_second_writer_wait() {
        let root = temp_root("lock");
        let lock = ConnorMetaLock::acquire(&root, "a").unwrap();
        let second_root = root.clone();
        let second = std::thread::spawn(move || {
            let lock = ConnorMetaLock::acquire(&second_root, "a").unwrap();
            let mut meta = lock.read().unwrap().unwrap_or_default();
            meta.rules.push("second".to_string());
            lock.save(&meta).unwrap();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            !second.is_finished(),
            "the second writer waits for the lock"
        );
        let mut meta = lock.read().unwrap().unwrap_or_default();
        meta.rules.push("first".to_string());
        lock.save(&meta).unwrap();
        drop(lock);
        second.join().unwrap();
        let saved = ScopeHelpers::read_connor_meta(&root, "a").unwrap().unwrap();
        assert_eq!(saved.rules, ["first", "second"], "no edit is lost");
    }

    #[test]
    fn parallel_edits_all_survive() {
        let root = temp_root("parallel");
        let writers: Vec<_> = (0..8)
            .map(|n| {
                let root = root.clone();
                std::thread::spawn(move || {
                    let lock = ConnorMetaLock::acquire(&root, "a").unwrap();
                    let mut meta = lock.read().unwrap().unwrap_or_default();
                    meta.rules.push(format!("rule {n}"));
                    lock.save(&meta).unwrap();
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        let saved = ScopeHelpers::read_connor_meta(&root, "a").unwrap().unwrap();
        assert_eq!(saved.rules.len(), 8, "{:?}", saved.rules);
    }

    #[test]
    fn folders_outside_the_repo_are_refused() {
        let root = temp_root("escape");
        for folder in ["../x", "a/../../x", "/etc", "/tmp/x"] {
            assert!(
                matches!(
                    ConnorMetaLock::acquire(&root, folder),
                    Err(BackendError::InvalidPath { .. })
                ),
                "{folder}"
            );
        }
        for folder in [".", "a/b", "a/"] {
            assert!(ConnorMetaLock::acquire(&root, folder).is_ok(), "{folder}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_repo_is_refused() {
        let root = temp_root("link");
        let outside = temp_root("outside");
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        for folder in ["link", "link/new/deep"] {
            assert!(
                matches!(
                    ConnorMetaLock::acquire(&root, folder),
                    Err(BackendError::InvalidPath { .. })
                ),
                "{folder}"
            );
        }
    }
}
