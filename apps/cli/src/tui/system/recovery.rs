//! The in-app editor's unsaved text, for an end of the process while the editor is open (a
//! signal, a closed terminal, a quit): it goes to a file of its own in the session data
//! folder (`unsaved/`), never over the edited file. The next start, and the next edit of
//! that file, say where it is. The user deletes it. Its first line names the edited file:
//! the path does not always fit in a file name.
//!
//! The text is held here, outside the UI loop: once the terminal is gone that loop does not
//! return (see `ending`).

use std::fs::OpenOptions;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use connor_backend::scope::UserState;

/// Folder of the kept texts in the session data folder.
const FOLDER: &str = "unsaved";
/// Starts the first line of a kept text; the edited file's path follows, as a JSON string.
const HEADER: &str = "Connor kept this unsaved text of ";
/// How much of the edited file's name the kept file's name has, in characters.
const NAME_MAX: usize = 40;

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
            "Connor ended while `{}` had unsaved text. That text is in {}, after the first line: delete the file when you do not need it",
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
        let path = dir.join(format!("{ms}-{}", Self::file_name(&draft.title)));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path)?;
        let title = serde_json::to_string(&draft.title)?;
        write!(file, "{HEADER}{title}\n{}", draft.text)?;
        file.sync_all()?;
        Ok(Kept {
            title: draft.title.clone(),
            path,
        })
    }

    /// A hash of the path `title`, then the start of its last part.
    fn file_name(title: &str) -> String {
        let mut hash = DefaultHasher::new();
        title.hash(&mut hash);
        let base = title.rsplit('/').next().unwrap_or(title);
        let base: String = base.chars().take(NAME_MAX).collect();
        format!("{:016x}-{base}", hash.finish())
    }

    /// The path in the first line of the kept file `path`.
    fn title_of(path: &Path) -> Option<String> {
        let mut line = String::new();
        let file = std::fs::File::open(path).ok()?;
        BufReader::new(file).read_line(&mut line).ok()?;
        serde_json::from_str(line.strip_prefix(HEADER)?).ok()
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
                let path = entry.path();
                let title = Self::title_of(&path)?;
                Some(Kept { title, path })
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
        let saved = std::fs::read_to_string(&kept.path).unwrap();
        assert_eq!(saved.split_once('\n').unwrap().1, draft.text);
        assert_eq!(kept.title, draft.title);
        assert_eq!(unsaved.list(), std::slice::from_ref(&kept));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&kept.path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn unsaved_text_of_a_file_with_a_long_path_is_kept_too() {
        let root = connor_backend::scope::TestRepo::new("tui-unsaved-long").canonical();
        let unsaved = Unsaved::new(&root);
        // Two files that differ only in a folder, each path longer than a file name can be.
        let folders = "a long folder \u{e9}/".repeat(20);
        for (part, text) in [("x", "one\n"), ("y", "two")] {
            let title = format!("{folders}{part}/{}.md", "n\u{e9}".repeat(60));
            unsaved.hold(Some(Draft {
                title: title.clone(),
                text: text.into(),
            }));
            let kept = unsaved.keep().unwrap().unwrap();
            assert_eq!(kept.title, title);
            assert!(unsaved.list().contains(&kept), "the whole path is known");
            let saved = std::fs::read_to_string(&kept.path).unwrap();
            assert_eq!(saved.split_once('\n').unwrap().1, text);
        }
        assert_eq!(unsaved.list().len(), 2);
    }
}
