//! Text edited in `$VISUAL` / `$EDITOR` (fallback `vi`): Ctrl+G for the input. The caller
//! leaves the full-screen terminal first and enters it again after. All other texts open in
//! the in-app vim editor (see `tui::embedded`); [`EditTarget`] names them.

use connor_backend::agent::{HistoryPlace, KeptFor};

use std::path::PathBuf;
use std::process::Command;

/// What the text in the in-app editor becomes (`/context`, `/context summary edit`, `/spec edit`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditTarget {
    /// The open thread's summary (empty removes it).
    Summary,
    /// The `[context]` notes for the next message, all of them (empty removes them).
    Context,
    /// One of the texts that go with every message, by its place: of the thread, or of those
    /// kept for every thread.
    Lasting { at: usize, kept: Option<KeptFor> },
    /// One text of the open thread's conversation.
    History {
        place: HistoryPlace,
        /// A message or a reply; a tool result is plain text.
        markdown: bool,
    },
    /// A rule file, `.connor.md` or pinned file, by its path in the thread's checkout.
    File { path: String },
    /// The open thread's plan, for the user to change before it starts.
    Plan,
    /// A goal and its workers, before they start.
    Fleet,
    /// The `.connor.md` of this component folder (in the main tree).
    Spec { folder: String },
    /// The `.connor.jsonc` of this folder of the thread's checkout.
    Meta { folder: String },
    /// The user's `context.json` of this project, or of all projects: the text around the
    /// prompts, and what goes with every message.
    Kept(KeptFor),
}

/// An edit a command asked for, with the text the editor starts from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditRequest {
    pub target: EditTarget,
    pub text: String,
}

pub struct ExternalEditor {
    /// A shell command line; the file path is added as its last argument.
    pub command: String,
}

impl ExternalEditor {
    /// `$VISUAL`, else `$EDITOR`, else `vi`; blank values are skipped.
    pub fn from_env() -> Self {
        Self::pick(std::env::var("VISUAL").ok(), std::env::var("EDITOR").ok())
    }

    fn pick(visual: Option<String>, editor: Option<String>) -> Self {
        let command = [visual, editor]
            .into_iter()
            .flatten()
            .find(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "vi".to_string());
        Self { command }
    }

    /// Writes `text` to a temp file, runs the editor on it, and reads it back.
    /// `Ok(None)`: the editor exited non-zero; keep the input as it was.
    pub fn edit(&self, text: &str) -> Result<Option<String>, String> {
        let path = Self::temp_path();
        std::fs::write(&path, text)
            .map_err(|err| format!("cannot write {}: {err}", path.display()))?;
        let result = self.run(&path);
        let _ = std::fs::remove_file(&path);
        result
    }

    fn run(&self, path: &std::path::Path) -> Result<Option<String>, String> {
        // `sh -c '<editor> "$1"'` lets the editor value carry flags (`code -w`).
        let status = connor_backend::scope::ChildEnv::scrub(&mut Command::new("sh"))
            .arg("-c")
            .arg(format!("{} \"$1\"", self.command))
            .arg("connor-editor")
            .arg(path)
            .status()
            .map_err(|err| format!("cannot start `{}`: {err}", self.command))?;
        if !status.success() {
            return Ok(None);
        }
        let edited = std::fs::read_to_string(path)
            .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        Ok(Some(Self::trim_final_newline(edited)))
    }

    /// Editors add a final newline; the input does not want it.
    fn trim_final_newline(mut text: String) -> String {
        if text.ends_with('\n') {
            text.pop();
            if text.ends_with('\r') {
                text.pop();
            }
        }
        text
    }

    fn temp_path() -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!("connor-message-{}-{nanos}.md", std::process::id()))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A fake editor: a script that appends a line, or fails.
    pub fn fake_editor(dir: &std::path::Path, ok: bool) -> String {
        std::fs::create_dir_all(dir).unwrap();
        let script = dir.join(if ok { "ed-ok.sh" } else { "ed-fail.sh" });
        let body = if ok {
            "#!/bin/sh\nprintf '%s\\n' ' and more' >> \"$1\"\n"
        } else {
            "#!/bin/sh\necho junk > \"$1\"\nexit 3\n"
        };
        std::fs::write(&script, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        script.display().to_string()
    }

    #[test]
    fn picks_visual_then_editor_then_vi() {
        let pick = |v: Option<&str>, e: Option<&str>| {
            ExternalEditor::pick(v.map(str::to_string), e.map(str::to_string)).command
        };
        assert_eq!(pick(Some("nvim"), Some("nano")), "nvim");
        assert_eq!(pick(Some(" "), Some("nano")), "nano");
        assert_eq!(pick(None, None), "vi");
    }

    #[test]
    fn edits_the_text_and_keeps_it_on_a_failed_exit() {
        let dir = connor_backend::scope::TestRepo::new("ed-test");
        let ok = ExternalEditor::pick(None, Some(fake_editor(&dir, true)));
        assert_eq!(ok.edit("draft").unwrap().as_deref(), Some("draft and more"));
        let fail = ExternalEditor::pick(None, Some(fake_editor(&dir, false)));
        assert_eq!(fail.edit("draft").unwrap(), None);
    }
}
