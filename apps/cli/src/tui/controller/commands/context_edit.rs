//! Enter in the `/context` list: the text opens in the in-app editor, and `:q` comes back to
//! the list. The conversation has a list of its own, one row for each message, reply, call and
//! result.
//!
//! What Connor cannot change (a tool call, its own instructions, a conversation that an
//! agent CLI keeps) opens as text to read.

use connor_backend::agent::{HistoryPart, HistoryPlace, PromptParts};
use connor_backend::llm::ContentBlock;

use super::Controller;
use crate::tui::controller::context_rows::ContextText;
use crate::tui::sheet::{Sheet, SheetKind, SheetRow};
use crate::tui::state::Overlay;
use crate::tui::system::external::{EditRequest, EditTarget};
use crate::tui::view::lines::LineHelpers;

const SPEC_FILE: &str = ".connor.md";
const META_RULES: &str = ".connor.jsonc rules";

impl Controller {
    // ----- the parts Connor adds -----

    /// Opens the text of a system prompt part, or the file it comes from; `false` when it
    /// can only be read.
    pub(super) fn edit_part(&mut self, source: &str) -> Result<bool, String> {
        // What goes along is Connor's own, also in a thread of an agent CLI.
        let project = source.strip_prefix("file: ");
        let own = Self::around(source)
            || project.is_some()
            || source.starts_with("text: ")
            || source.starts_with("pin: ");
        if self.context_busy().is_some() || (!own && self.context_locked().is_some()) {
            return Ok(false);
        }
        let (thread, root) = self.context_thread()?;
        let texts = &thread.prompt_parts.texts;
        let at = texts
            .iter()
            .position(|t| PromptParts::text_source(t) == source);
        if let Some(at) = at {
            self.edit = Some(EditRequest {
                target: EditTarget::Lasting { at },
                text: texts[at].clone(),
            });
            return Ok(true);
        }
        if Self::around(source) || ["system prefix", "system suffix"].contains(&source) {
            self.edit_meta()?;
            return Ok(true);
        }
        if source == "summary" {
            self.edit = Some(EditRequest {
                target: EditTarget::Summary,
                text: thread.summary.unwrap_or_default(),
            });
            return Ok(true);
        }
        let path = if source == "pack: spec" {
            ContextText::in_folder(&thread.scope, SPEC_FILE)
        } else if let Some(path) = source.strip_prefix(&PromptParts::pin_source("")) {
            path.to_string()
        } else if let Some(path) = project {
            path.to_string()
        } else if let Some(folder) = source.strip_suffix(META_RULES) {
            let folder = Some(folder.trim_end_matches('/')).filter(|f| !f.is_empty());
            let folder = folder.unwrap_or(".").to_string();
            let text = self.meta_file_text(&folder)?;
            self.edit = Some(EditRequest {
                target: EditTarget::Meta { folder },
                text,
            });
            return Ok(true);
        } else {
            source.to_string()
        };
        if !root.join(&path).is_file() {
            return Ok(false);
        }
        let text = Self::checkout_text(&root, &path)?;
        self.edit = Some(EditRequest {
            target: EditTarget::File { path },
            text,
        });
        Ok(true)
    }

    /// Why the conversation and what Connor adds cannot change now.
    fn context_locked(&self) -> Option<String> {
        let open = self.open.as_ref()?;
        if Self::is_cli(&open.header) {
            let tool = self.context_tool().unwrap_or_default();
            return Some(format!("{tool} keeps this conversation"));
        }
        self.context_busy().map(str::to_string)
    }

    /// Why nothing can change now, the notes for the next message neither.
    pub(super) fn context_busy(&self) -> Option<&'static str> {
        let open = self.open.as_ref()?;
        if self.app.status.running {
            return Some("a run is in progress");
        }
        let pending = open.run.thread().is_some_and(|t| t.pending.is_some());
        pending.then_some("a request waits for your answer")
    }

    fn checkout_text(root: &std::path::Path, path: &str) -> Result<String, String> {
        std::fs::read_to_string(root.join(path))
            .map_err(|err| format!("cannot read `{path}`: {err}"))
    }

    /// A file of the thread's checkout as it is now, for the in-app editor.
    pub(in crate::tui::controller) fn context_file_text(
        &self,
        path: &str,
    ) -> Result<String, String> {
        Self::checkout_text(&self.context_thread()?.1, path)
    }

    /// Saves a rule file, a `.connor.md` or a pinned file (maybe outside the repo); a pin takes the new text.
    pub(super) fn save_context_file(&mut self, path: &str, text: &str) -> Result<(), String> {
        let (thread, root) = self.context_thread()?;
        let file = root.join(path);
        let old = std::fs::read_to_string(&file).unwrap_or_default();
        // The editor gives the text without its final newline; a file that had one keeps it.
        let end = match old.ends_with('\n') && !text.is_empty() {
            true if old.ends_with("\r\n") => "\r\n",
            true => "\n",
            false => "",
        };
        std::fs::write(&file, format!("{text}{end}"))
            .map_err(|err| format!("cannot write `{path}`: {err}"))?;
        let outside = std::path::Path::new(path).is_absolute();
        let copy = if outside || root == self.root {
            ""
        } else {
            " in this thread's own copy of the repo"
        };
        let mut said = format!("saved `{path}`{copy}, for the next message on");
        if let Some(folder) = path.strip_suffix(SPEC_FILE).filter(|_| !outside) {
            let folder = Some(folder.trim_end_matches('/')).filter(|f| !f.is_empty());
            said.push_str(&Self::spec_problems(&root, folder.unwrap_or("."))?);
        }
        let parts = thread.prompt_parts;
        if parts.pins.iter().any(|p| p.path == path) {
            let paths: Vec<String> = parts.pins.iter().map(|p| p.path.clone()).collect();
            let others: Vec<String> = paths.iter().filter(|p| *p != path).cloned().collect();
            // Unpinned and pinned again: a file that stays pinned keeps its old text.
            let next = parts
                .update(&root, parts.off.clone(), &others)
                .and_then(|rest| rest.update(&root, parts.off.clone(), &paths))
                .map_err(|err| format!("saved `{path}`, but its pin has the old text: {err}"))?;
            self.change_parts(|parts| *parts = next)?;
        }
        self.app.transcript.notice(said);
        Ok(())
    }

    /// One text for every message of the thread as it is now, for the in-app editor.
    pub(in crate::tui::controller) fn lasting_text(&self, at: usize) -> Result<String, String> {
        let texts = self.context_thread()?.0.prompt_parts.texts;
        Ok(texts
            .get(at)
            .ok_or("this text is not there any more")?
            .clone())
    }

    pub(super) fn save_lasting(&mut self, at: usize, text: &str) -> Result<(), String> {
        if text.trim().is_empty() {
            return Err("the text is empty: x in the list removes it".to_string());
        }
        let was = PromptParts::text_source(&self.lasting_text(at)?);
        let mut parts = self.context_thread()?.0.prompt_parts;
        parts.set_text(Some(&was), text)?;
        self.change_parts(|old| *old = parts)?;
        self.app
            .transcript
            .notice("saved: it goes with every message of this thread".to_string());
        Ok(())
    }

    /// The notes for the next message, all of them; empty removes them. Starts a thread
    /// when none is open, as sending does.
    pub(super) fn save_notes(&mut self, text: &str) -> Result<(), String> {
        self.not_running("change the notes")?;
        let empty = text.trim().is_empty();
        if self.open.is_none() {
            if empty {
                return Err("no context added: the text is empty".to_string());
            }
            self.new_thread(None)?;
        }
        self.change_thread("change the notes", |t| t.replace_context(text))?;
        let said = if empty {
            "no note goes with your next message"
        } else {
            "the note goes with your next message (/context shows it)"
        };
        self.app.transcript.notice(said.to_string());
        Ok(())
    }

    // ----- the conversation -----

    pub(super) fn open_history(&mut self) -> Result<(), String> {
        let (thread, _) = self.context_thread()?;
        let rows = ContextText::history_rows(&thread);
        let last = rows
            .iter()
            .filter(|r| matches!(r, SheetRow::Item(_)))
            .count();
        self.app.sheet = Some(Sheet {
            kind: SheetKind::ContextHistory,
            title: "The conversation".to_string(),
            subtitle: match self.context_locked() {
                Some(reason) => format!("read only: {reason}"),
                None => "as the model reads it".to_string(),
            },
            rows,
            query: Some(String::new()),
            // The newest message is the one people look for.
            selected: last.saturating_sub(1),
            choice: None,
            ask: None,
        });
        Ok(())
    }

    /// Enter on a message: in the editor, or as text when it cannot change.
    pub(in crate::tui::controller) fn pick_history(&mut self, id: &str) -> Result<(), String> {
        let place = ContextText::place(id).ok_or("this message is not there any more")?;
        let locked = self.context_locked();
        let (thread, _) = self.context_thread()?;
        let parts = thread.history();
        let part = parts
            .iter()
            .find(|p| p.place == place)
            .ok_or("this message is not there any more")?;
        if let (Some(text), None) = (part.text(), &locked) {
            self.edit = Some(EditRequest {
                target: EditTarget::History {
                    place,
                    markdown: matches!(part.block, ContentBlock::Text { .. }),
                },
                text: text.to_string(),
            });
            return Ok(());
        }
        let (label, _) = ContextText::label(part);
        let text = match part.block {
            ContentBlock::ToolUse { name, input, .. } => format!(
                "{name}\n{}",
                serde_json::to_string_pretty(input).unwrap_or_default()
            ),
            _ => part.text().unwrap_or(&label).to_string(),
        };
        let lines = text.lines().map(str::to_string).collect();
        let title = format!("{} · read only", LineHelpers::cut(&label, 40));
        self.app.overlay = Some(Overlay::new(&title, lines));
        Ok(())
    }

    /// One text of the conversation as it is now, for the in-app editor.
    pub(in crate::tui::controller) fn conversation_text(
        &self,
        place: HistoryPlace,
    ) -> Result<String, String> {
        let (thread, _) = self.context_thread()?;
        let parts = thread.history();
        let part = parts.iter().find(|p| p.place == place);
        let text = part.and_then(HistoryPart::text);
        Ok(text
            .ok_or("this message is not in the conversation any more")?
            .to_string())
    }

    pub(super) fn save_history(&mut self, place: HistoryPlace, text: &str) -> Result<(), String> {
        let mut changed = Ok(());
        self.change_thread("change the conversation", |t| {
            changed = t.edit_history(place, text);
        })?;
        changed?;
        self.app.transcript.notice(
            "changed: the model reads the new text from the next message on; the lines above stay as they were"
                .to_string(),
        );
        Ok(())
    }

    /// The editor closed over a list: the list shows what changed, at the same row.
    pub(in crate::tui::controller) fn context_edited(&mut self) -> Result<(), String> {
        match self.app.sheet.as_ref().map(|s| s.kind) {
            Some(SheetKind::Context | SheetKind::ContextOwn) => self.refill_context(),
            Some(SheetKind::ContextHistory) => {
                let rows = ContextText::history_rows(&self.context_thread()?.0);
                if let Some(sheet) = &mut self.app.sheet {
                    sheet.rows = rows;
                    sheet.move_by(0);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
