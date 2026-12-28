//! The in-app editor's unsaved text, for an end of the process while the editor is open (a
//! signal, a closed terminal, a quit): it goes to a file of its own in the session data
//! folder (`unsaved/`), never over the edited file. The next start, and the next edit of
//! that file, say where it is. The user deletes it.
//!
//! The text is held here, outside the UI loop: once the terminal is gone that loop does not
//! return (see `ending`).

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use connor_backend::scope::UserState;

/// Folder of the kept texts in the session data folder.
const FOLDER: &str = "unsaved";

/// Unsaved text of the file `title` (repo-relative).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub title: String,
    pub text: String,
}

/// A text an earlier end of the process kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub title: String,
    pub path: PathBuf,
}

impl Kept {
    pub fn notice(&self) -> String {
        format!(
            "Connor ended while `{}` had unsaved text. That text is in {}: delete the file when you do not need it",
            self.title,
            self.path.display()
        )
    }
}

/// The text the open editor did not save yet. Clones share it.
#[derive(Clone)]
pub struct Unsaved {
    root: PathBuf,
    draft: Arc<Mutex<Option<Draft>>>,
}

impl Unsaved {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            draft: Arc::default(),
        }
    }

    /// The editor's unsaved text now; `None` when there is none.
    pub fn hold(&self, draft: Option<Draft>) {
        *self.draft.lock().unwrap_or_else(PoisonError::into_inner) = draft;
    }

    /// Writes the held text to its own private file, once; `None` when there is none.
    pub fn keep(&self) -> Option<Result<Kept, String>> {
        let draft = self
            .draft
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()?;
        let kept = self
            .write(&draft)
            .map_err(|err| format!("the unsaved text of `{}` is lost: {err}", draft.title));
        Some(kept)
    }

    fn write(&self, draft: &Draft) -> std::io::Result<Kept> {
        let dir = UserState::ensure(&self.root)?.join(FOLDER);
        std::fs::create_dir_all(&dir)?;
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let name = draft.title.replace('%', "%25").replace('/', "%2F");
        let path = dir.join(format!("{ms}-{name}"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path)?;
        file.write_all(draft.text.as_bytes())?;
        file.sync_all()?;
        Ok(Kept {
            title: draft.title.clone(),
            path,
        })
    }

    /// The kept texts, oldest first.
    pub fn list(&self) -> Vec<Kept> {
        let dir = UserState::dir(&self.root).join(FOLDER);
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut kept: Vec<Kept> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let (ms, title) = name.split_once('-')?;
                ms.parse::<u128>().ok()?;
                Some(Kept {
                    title: title.replace("%2F", "/").replace("%25", "%"),
                    path: entry.path(),
                })
            })
            .collect();
        kept.sort_by(|a, b| a.path.cmp(&b.path));
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsaved_text_goes_to_a_private_file_of_its_own_once() {
        let root = connor_backend::scope::TestRepo::new("tui-unsaved").canonical();
        let unsaved = Unsaved::new(&root);
        assert!(unsaved.keep().is_none() && unsaved.list().is_empty());
        let draft = Draft {
            title: "a%2F/.connor.md".into(),
            text: "# A\nmine\n".into(),
        };
        unsaved.hold(Some(draft.clone()));
        let kept = unsaved.clone().keep().unwrap().unwrap();
        assert!(unsaved.keep().is_none(), "written once");
        assert_eq!(std::fs::read_to_string(&kept.path).unwrap(), draft.text);
        assert_eq!(kept.title, draft.title);
        assert_eq!(unsaved.list(), std::slice::from_ref(&kept));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&kept.path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
