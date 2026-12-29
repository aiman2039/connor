//! Enter in the `/context` list: the text opens in the in-app editor, and `:q` comes back to
//! the list. The conversation has a list of its own, one row for each message, reply, call and
//! result.
//!
//! What Connor cannot change (a tool call, its own instructions, a conversation that an
//! agent CLI keeps) opens as text to read.

use std::path::Path;

use connor_backend::agent::{
    AgentThread, CliUse, HistoryPart, HistoryPlace, MESSAGE_PREFIX, MESSAGE_SUFFIX, PromptParts,
};
use connor_backend::llm::{ContentBlock, Role};

use super::Controller;
use super::context::ContextLines;
use crate::tui::sheet::{Sheet, SheetItem, SheetKind, SheetRow};
use crate::tui::state::Overlay;
use crate::tui::system::external::{EditRequest, EditTarget};
use crate::tui::view::lines::LineHelpers;
use crate::tui::view::steps::Steps;

const SPEC_FILE: &str = ".connor.md";
const META_RULES: &str = ".connor.jsonc rules";
/// The most of a message that its row shows.
const ROW_CHARS: usize = 100;

impl Controller {
    // ----- the parts Connor adds -----

    /// Opens the text of a system prompt part, or the file it comes from; `false` when it
    /// can only be read.
    pub(super) fn edit_part(&mut self, source: &str) -> Result<bool, String> {
        if self.context_locked().is_some() {
            return Ok(false);
        }
        let (thread, root) = self.context_thread()?;
        let around = [
            MESSAGE_PREFIX,
            MESSAGE_SUFFIX,
            "system prefix",
            "system suffix",
        ];
        if around.contains(&source) {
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
        let text = ContextText::read(&root, &path)?;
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
            return Some(format!("{} keeps this conversation", open.header.model));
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

    /// A file of the thread's checkout as it is now, for the in-app editor.
    pub(in crate::tui::controller) fn context_file_text(
        &self,
        path: &str,
    ) -> Result<String, String> {
        ContextText::read(&self.context_thread()?.1, path)
    }

    /// Saves a rule file, a `.connor.md` or a pinned file; a pin takes the new text.
    pub(super) fn save_context_file(&mut self, path: &str, text: &str) -> Result<(), String> {
        let (thread, root) = self.context_thread()?;
        std::fs::write(root.join(path), text)
            .map_err(|err| format!("cannot write `{path}`: {err}"))?;
        let copy = if root == self.root {
            ""
        } else {
            " in this thread's own copy of the repo"
        };
        let mut said = format!("saved `{path}`{copy}, for the next message on");
        if let Some(folder) = path.strip_suffix(SPEC_FILE) {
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
            Some(SheetKind::Context) => self.show_context(),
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

/// Rows and texts of the conversation.
pub(super) struct ContextText;

impl ContextText {
    /// The group of the context list: the size of the conversation, and its summary.
    pub fn group(thread: &AgentThread, cli: Option<CliUse>) -> Vec<SheetRow> {
        let parts = thread.history();
        let summary = thread.summary.as_deref().filter(|s| !s.trim().is_empty());
        let summary = summary.map(ContextLines::estimate);
        let said: u64 = parts.iter().map(|p| p.tokens).sum();
        let sum = match cli {
            Some(CliUse {
                context, window, ..
            }) if window > 0 => format!(
                "{} of {} tokens",
                ContextLines::tokens(context),
                ContextLines::tokens(window)
            ),
            Some(cli) => format!("{} tokens", ContextLines::tokens(cli.context)),
            None => format!(
                "{} tokens",
                ContextLines::tokens(said + summary.unwrap_or_default())
            ),
        };
        let mut rows = vec![SheetRow::Total("The conversation now".to_string(), sum)];
        if let Some(tokens) = summary {
            rows.push(SheetRow::Item(SheetItem {
                id: "part:summary".to_string(),
                label: "Summary of earlier messages".to_string(),
                hint: ContextLines::tokens(tokens),
                ..SheetItem::default()
            }));
        }
        if parts.is_empty() {
            rows.push(SheetRow::Text("No messages yet".to_string()));
        } else {
            let texts = parts
                .iter()
                .filter(|p| matches!(p.block, ContentBlock::Text { .. }))
                .count();
            let steps = parts.len() - texts;
            let count =
                |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
            rows.push(SheetRow::Item(SheetItem {
                id: "history".to_string(),
                label: if steps == 0 {
                    count(texts, "message")
                } else {
                    format!("{}, {}", count(texts, "message"), count(steps, "tool step"))
                },
                hint: ContextLines::tokens(said),
                ..SheetItem::default()
            }));
        }
        rows
    }

    fn history_rows(thread: &AgentThread) -> Vec<SheetRow> {
        let mut rows = Vec::new();
        if thread.compacted_messages > 0 {
            rows.push(SheetRow::Text(
                "Earlier messages are in the summary.".to_string(),
            ));
        }
        let mut subject = String::new();
        for part in thread.history() {
            let (label, words) = Self::label(&part);
            // A result is found by what its call was about.
            match part.block {
                ContentBlock::ToolUse { .. } => subject.clone_from(&words),
                ContentBlock::ToolResult { .. } => {}
                _ => subject.clear(),
            }
            rows.push(SheetRow::Item(SheetItem {
                id: format!("{}:{}", part.place.message, part.place.at),
                label,
                hint: ContextLines::tokens(part.tokens),
                words: subject.clone(),
                dim: part.text().is_none(),
                ..SheetItem::default()
            }));
        }
        rows
    }

    fn place(id: &str) -> Option<HistoryPlace> {
        let (message, at) = id.split_once(':')?;
        Some(HistoryPlace {
            message: message.parse().ok()?,
            at: at.parse().ok()?,
        })
    }

    /// What a row says, and what else finds it.
    fn label(part: &HistoryPart<'_>) -> (String, String) {
        let first = |text: &str| {
            let line = text.lines().find(|l| !l.trim().is_empty());
            LineHelpers::cut(line.unwrap_or("(empty)").trim(), ROW_CHARS)
        };
        match part.block {
            ContentBlock::Text { text } if part.role == Role::Assistant => {
                (format!("Reply: {}", first(text)), String::new())
            }
            // `[command]`, `[gate]`, `[context]`: a note, with its own name.
            ContentBlock::Text { text } if text.starts_with('[') => (first(text), String::new()),
            ContentBlock::Text { text } => (format!("You: {}", first(text)), String::new()),
            ContentBlock::ToolUse { name, input, .. } => {
                let says = Steps::now(name, input).unwrap_or_else(|| name.clone());
                (says.clone(), format!("{name} {says}"))
            }
            ContentBlock::ToolResult { content, .. } => {
                (format!("  Result: {}", first(content)), String::new())
            }
            ContentBlock::Image(image) => (
                format!("Image: {}", image.name.as_deref().unwrap_or("no name")),
                String::new(),
            ),
        }
    }

    fn in_folder(folder: &str, name: &str) -> String {
        if folder == "." || folder.is_empty() {
            name.to_string()
        } else {
            format!("{folder}/{name}")
        }
    }

    fn read(root: &Path, path: &str) -> Result<String, String> {
        std::fs::read_to_string(root.join(path))
            .map_err(|err| format!("cannot read `{path}`: {err}"))
    }
}
