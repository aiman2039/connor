//! Text edited outside the terminal UI, in `$VISUAL` or `$EDITOR` (`/summary edit`,
//! `/context add` with no text). The controller asks for an edit; the main loop leaves
//! the full screen, runs the editor, and gives the text back.

use std::path::Path;
use std::process::Command;

/// What the edited text becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditTarget {
    /// The open thread's summary (empty removes it).
    Summary,
    /// A `[context]` note for the next message (empty adds nothing).
    Context,
}

/// An edit the controller asked for, with the text the editor starts from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditRequest {
    pub target: EditTarget,
    pub text: String,
}

/// Editor used when neither `$VISUAL` nor `$EDITOR` is set.
const FALLBACK_EDITOR: &str = "vi";

pub struct ExternalEditor;

impl ExternalEditor {
    /// Writes `text` to a temp file, waits for the editor, and returns the saved text.
    pub fn edit(text: &str) -> Result<String, String> {
        let path =
            std::env::temp_dir().join(format!("connor-edit-{}.md", uuid::Uuid::new_v4().simple()));
        std::fs::write(&path, text)
            .map_err(|err| format!("cannot write {}: {err}", path.display()))?;
        let result = Self::run(&Self::command(), &path).and_then(|()| {
            std::fs::read_to_string(&path)
                .map_err(|err| format!("cannot read {}: {err}", path.display()))
        });
        let _ = std::fs::remove_file(&path);
        result
    }

    /// `$VISUAL`, then `$EDITOR`, then `vi`; split on whitespace (`code -w` works).
    fn command() -> Vec<String> {
        let line = ["VISUAL", "EDITOR"]
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.trim().is_empty())
            .unwrap_or_else(|| FALLBACK_EDITOR.to_string());
        line.split_whitespace().map(str::to_string).collect()
    }

    fn run(command: &[String], path: &Path) -> Result<(), String> {
        let (program, args) = command
            .split_first()
            .ok_or("no editor; set $VISUAL or $EDITOR")?;
        let status = Command::new(program)
            .args(args)
            .arg(path)
            .status()
            .map_err(|err| format!("cannot start the editor `{program}`: {err}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!(
                "the editor `{program}` failed ({status}); nothing was saved"
            ))
        }
    }
}
