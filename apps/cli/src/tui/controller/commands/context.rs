//! `/context` (#267, #728): what the model reads besides the message, by how long it holds:
//! the next message, this thread, every thread of the project or of all projects (only this
//! user's), every thread for everyone (`.connor.jsonc`); then what is there already, the
//! conversation and Connor's own prompt. Enter opens a text in the in-app editor
//! (`context_edit`), Space turns it off and on, `x` removes it, ← → changes how long it holds
//! (`context_kept`).
//!
//! The same for a thread on an agent CLI: Connor sends it the lasting texts and files with a
//! message, and it gets no prompt of Connor's own.

use connor_backend::agent::{
    AgentRunner, AgentThread, CliStates, MESSAGE_PREFIX, MESSAGE_SUFFIX, PromptParts,
    PromptPreview, ScopePack, ThreadStore,
};
use connor_backend::llm::DefaultProvider;
use connor_backend::scope::{PromptWrap, ScopeHelpers};

use super::Controller;
use crate::tui::controller::context_rows::{ContextInput, ContextLines, ContextModel};
use crate::tui::sheet::{Sheet, SheetKind, SheetRow};
use crate::tui::state::Overlay;
use crate::tui::system::external::{EditRequest, EditTarget};

const META_FILE: &str = ".connor.jsonc";

/// What a row of the context list is, from its id.
#[derive(Debug, PartialEq, Eq)]
enum ContextRow<'a> {
    /// The conversation, as a list of its own.
    History,
    /// The parts of Connor's own prompt, as a list of its own.
    Own,
    /// A text or file that goes with every message, or a part of the system prompt, by its
    /// source.
    Part(&'a str),
    NewPin,
    Notes,
    NewText,
    Tools,
    Sent,
    Edit,
}

impl<'a> ContextRow<'a> {
    fn of(id: &'a str) -> Option<Self> {
        if let Some(source) = id.strip_prefix("part:") {
            return Some(Self::Part(source));
        }
        Some(match id {
            "history" => Self::History,
            "new-pin" => Self::NewPin,
            "notes" => Self::Notes,
            "new-text" => Self::NewText,
            "parts" => Self::Own,
            "tools" => Self::Tools,
            "sent" => Self::Sent,
            "edit" => Self::Edit,
            _ => return None,
        })
    }
}

impl Controller {
    /// `/context`; words after it stay in the message box.
    pub(super) fn context_command(&mut self, arg: Option<&str>) -> Result<(), String> {
        let words = arg.map(str::trim).filter(|a| !a.is_empty());
        if let Some(rest) = words.and_then(|w| w.strip_prefix("summary")) {
            let rest = rest.trim();
            return self.summary_command((!rest.is_empty()).then_some(rest));
        }
        self.app.overlay = None;
        self.app.sheet = None;
        self.show_context()?;
        if let Some(words) = words {
            self.app.input.restore(words.to_string());
            self.app.flash = Some("Choose where it goes; your words are in the message box".into());
        }
        Ok(())
    }

    // ----- the list -----

    /// The agent CLI that runs the open thread, or the next new one.
    pub(super) fn context_tool(&self) -> Option<String> {
        match (&self.open, &self.defaults.instance) {
            (Some(open), _) => {
                let instance = CliStates::instance_of(&open.header.provider)?;
                Some(instance.to_string())
            }
            (None, Some(DefaultProvider::Cli(id))) => Some(id.clone()),
            _ => None,
        }
    }

    /// Opens the list, or fills it again at the same row.
    pub(super) fn show_context(&mut self) -> Result<(), String> {
        let (mut thread, root) = self.context_thread()?;
        let wrap = PromptWrap::collect(&root, &thread.scope);
        let lasting = thread.prompt_parts.lasting(&root, &wrap.files);
        let cli = self.context_tool().is_some();
        let ready = self.pack_ready(&root, &mut thread);
        let preview = (!cli && ready).then(|| AgentRunner::preview(&root, &thread, ""));
        let rows = ContextLines::rows(&ContextInput {
            thread: &thread,
            lasting: &lasting,
            wrap: &wrap,
            model: if cli {
                ContextModel::Cli(self.app.status.cli.as_ref().and_then(|c| c.usage))
            } else {
                ContextModel::Api(preview.as_ref())
            },
            pack: thread.scope_pack.as_ref(),
        });
        let subtitle = if self.open.is_some() {
            "in this thread"
        } else {
            "in the next new thread"
        };
        self.open_context_sheet(SheetKind::Context, ("Context", subtitle), rows);
        Ok(())
    }

    /// The parts of Connor's own prompt, each with its switch.
    fn show_own(&mut self) -> Result<(), String> {
        let (mut thread, root) = self.context_thread()?;
        if !self.pack_ready(&root, &mut thread) {
            return Err("still reading the code index".to_string());
        }
        let rows = ContextLines::own_rows(&AgentRunner::preview(&root, &thread, ""));
        let title = ("What Connor adds", "to every message");
        self.open_context_sheet(SheetKind::ContextOwn, title, rows);
        Ok(())
    }

    fn open_context_sheet(
        &mut self,
        kind: SheetKind,
        (title, subtitle): (&str, &str),
        rows: Vec<SheetRow>,
    ) {
        let open = self.app.sheet.as_ref().filter(|s| s.kind == kind);
        let mut sheet = Sheet {
            kind,
            title: title.to_string(),
            subtitle: subtitle.to_string(),
            rows,
            query: None,
            selected: open.map_or(0, |s| s.selected),
            choice: None,
            ask: None,
        };
        sheet.move_by(0);
        self.app.sheet = Some(sheet);
    }

    /// Fills the open one of the two lists again.
    pub(super) fn refill_context(&mut self) -> Result<(), String> {
        match self.app.sheet.as_ref().map(|s| s.kind) {
            Some(SheetKind::ContextOwn) => self.show_own(),
            _ => self.show_context(),
        }
    }

    /// Puts the scope pack into `thread` (a copy) when it is in memory. Else a background
    /// thread reads it, and [`Self::pack_read`] fills the list: decoding the code index
    /// here would freeze the screen.
    fn pack_ready(&mut self, root: &std::path::Path, thread: &mut AgentThread) -> bool {
        if let Some(pack) = ScopePack::built(root, &thread.scope) {
            thread.scope_pack = pack;
            return true;
        }
        if !std::mem::replace(&mut self.reading_pack, true) {
            self.bridge
                .read_pack(root.to_path_buf(), thread.scope.clone());
        }
        false
    }

    /// Reads the scope pack ahead, so that `/context` and the first message find it ready.
    pub fn warm_context(&mut self) {
        if let Ok((mut thread, root)) = self.context_thread() {
            self.pack_ready(&root, &mut thread);
        }
    }

    pub(in crate::tui::controller) fn pack_read(&mut self) {
        self.reading_pack = false;
        let sheet = self.app.sheet.as_ref();
        if sheet.is_some_and(|s| s.kind == SheetKind::Context)
            && let Err(reason) = self.show_context()
        {
            self.app.flash = Some(reason);
        }
    }

    /// The open thread (as last saved during a run), or what the next one starts with, and
    /// the folder it works in.
    pub(in crate::tui::controller) fn context_thread(
        &self,
    ) -> Result<(AgentThread, std::path::PathBuf), String> {
        let Some(open) = &self.open else {
            let mut draft = AgentThread::new(
                "draft".to_string(),
                self.defaults.scope.clone(),
                self.defaults.goal.clone(),
            );
            draft.plan = self.app.status.plan;
            draft.prompt_parts = self.draft_parts.clone();
            return Ok((draft, self.root.clone()));
        };
        let thread = if let Some(thread) = open.run.thread() {
            thread.clone()
        } else {
            let store = ThreadStore::new(&self.root);
            let loaded = store.load(&open.header.id);
            loaded.map_err(|err| err.to_string())?.1
        };
        Ok((thread, open.thread_root.clone()))
    }

    fn context_preview(&self) -> Result<PromptPreview, String> {
        let (mut thread, root) = self.context_thread()?;
        if let Some(pack) = ScopePack::built(&root, &thread.scope) {
            thread.scope_pack = pack;
        }
        Ok(AgentRunner::preview(&root, &thread, "<your message>"))
    }

    /// The selected row's id in the open context list.
    fn context_row(&self) -> Option<String> {
        let sheet = self.app.sheet.as_ref()?;
        let list = matches!(sheet.kind, SheetKind::Context | SheetKind::ContextOwn);
        list.then(|| sheet.picked())?.map(|item| item.id)
    }

    /// The notes that wait for the next message, in the in-app editor.
    fn edit_notes(&mut self) -> Result<(), String> {
        let (thread, _) = self.context_thread()?;
        self.edit = Some(EditRequest {
            target: EditTarget::Context,
            text: thread.pending_context().unwrap_or_default(),
        });
        Ok(())
    }

    /// Enter: the text of the row in the editor (to read when it cannot change), or what the
    /// row does.
    pub(in crate::tui::controller) fn context_pick(&mut self) -> Result<(), String> {
        let Some(id) = self.context_row() else {
            return Ok(());
        };
        let Some(row) = ContextRow::of(&id) else {
            return Ok(());
        };
        if let ContextRow::Part(source) = row
            && self.edit_part(source)?
        {
            return Ok(());
        }
        let (title, text) = match row {
            ContextRow::History => return self.open_history(),
            ContextRow::Notes if self.context_busy().is_none() => return self.edit_notes(),
            ContextRow::NewPin => return self.open_add(SheetKind::ContextPin),
            ContextRow::NewText => return self.open_add(SheetKind::ContextText),
            ContextRow::Own => return self.show_own(),
            ContextRow::Edit => return self.edit_meta(),
            ContextRow::Notes => {
                let (thread, _) = self.context_thread()?;
                let notes = thread.pending_context().unwrap_or_default();
                ("With your next message · read only".to_string(), notes)
            }
            ContextRow::Tools => {
                let tools = self.context_preview()?.tools.into_iter().map(|t| {
                    format!(
                        "{}, about {} tokens\n      {}",
                        t.name,
                        t.tokens,
                        t.description.replace('\n', " ")
                    )
                });
                let text = tools.collect::<Vec<_>>().join("\n");
                ("Tools Connor offers the model".to_string(), text)
            }
            ContextRow::Sent => {
                let preview = self.context_preview()?;
                let text = format!(
                    "SYSTEM PROMPT\n\n{}\n\nYOUR MESSAGE\n\n{}",
                    preview.system, preview.user_message
                );
                ("As the model gets it".to_string(), text)
            }
            ContextRow::Part(source) => {
                if source == "summary" {
                    // A CLI thread has no system prompt to find it in.
                    let summary = self.context_thread()?.0.summary.unwrap_or_default();
                    let lines = summary.lines().map(str::to_string).collect();
                    self.app.overlay = Some(Overlay::new("Summary · read only", lines));
                    return Ok(());
                }
                let (thread, root) = self.context_thread()?;
                let wrap = PromptWrap::collect(&root, &thread.scope);
                let lasting = thread.prompt_parts.lasting(&root, &wrap.files);
                if let Some(part) = lasting.into_iter().find(|p| p.source == source) {
                    let text = part.text.map_err(|why| why.clone())?;
                    let lines = text.lines().map(str::to_string).collect();
                    self.app.overlay = Some(Overlay::new("Goes along · read only", lines));
                    return Ok(());
                }
                let preview = self.context_preview()?;
                let found = preview
                    .message
                    .into_iter()
                    .chain(preview.items.into_iter().zip(preview.texts))
                    .find(|(item, _)| item.source == source);
                let (item, text) = found.ok_or("this part is not there any more")?;
                (format!("{} · read only", ContextLines::label(&item)), text)
            }
        };
        let lines = text.lines().map(str::to_string).collect();
        // Esc comes back to the list below.
        self.app.overlay = Some(Overlay::new(&title, lines));
        Ok(())
    }

    /// Space: the text, file or part off or on again.
    pub(in crate::tui::controller) fn context_toggle(&mut self) -> Result<(), String> {
        let Some(id) = self.context_row() else {
            return Ok(());
        };
        match ContextRow::of(&id) {
            Some(ContextRow::Part("summary")) => Err("the summary is always sent".to_string()),
            Some(ContextRow::Part(source)) => self.switch_part(source),
            Some(ContextRow::Notes) => Err("x removes it".to_string()),
            _ => Ok(()),
        }
    }

    /// ← →: the text or file holds for fewer or more threads.
    pub(in crate::tui::controller) fn context_side(&mut self, delta: isize) -> Result<(), String> {
        let Some(id) = self.context_row() else {
            return Ok(());
        };
        match ContextRow::of(&id) {
            Some(ContextRow::Part(source)) => self.move_kept(source, delta),
            _ => Ok(()),
        }
    }

    /// `x`: the text or file goes away.
    pub(in crate::tui::controller) fn context_remove(&mut self) -> Result<(), String> {
        let Some(id) = self.context_row() else {
            return Ok(());
        };
        let source = match ContextRow::of(&id) {
            Some(ContextRow::Notes) => {
                self.save_notes("")?;
                return self.show_context();
            }
            Some(ContextRow::Part(source)) => source,
            _ => return Ok(()),
        };
        if let Some((part, holds)) = self.kept_part(source)? {
            self.not_running("change the context")?;
            self.unkeep(&part, holds)?;
        } else if source.starts_with("file: ") || Self::around(source) {
            return Err(
                "It is in .connor.jsonc: Enter changes it, Space turns it off here".to_string(),
            );
        } else {
            return Err("this cannot be removed".to_string());
        }
        self.app.flash = Some(match self.context_tool() {
            Some(tool) if self.open.is_some() => {
                format!("Removed; {tool} hears it with your next message")
            }
            _ => "Removed".to_string(),
        });
        Ok(())
    }

    // ----- changing it -----

    /// The text before or after each message.
    pub(super) fn around(source: &str) -> bool {
        [MESSAGE_PREFIX, MESSAGE_SUFFIX].contains(&source)
    }

    fn switch_part(&mut self, source: &str) -> Result<(), String> {
        let goes_along = Self::around(source)
            || ["text: ", "pin: ", "file: "]
                .iter()
                .any(|kind| source.starts_with(kind));
        if !goes_along {
            let preview = self.context_preview()?;
            let item = preview.items.iter().find(|item| item.source == source);
            let item = item.ok_or("this part is not there any more")?;
            if !PromptParts::toggleable(item) {
                return Err(format!(
                    "{} is always sent: the agent needs it",
                    ContextLines::label(item)
                ));
            }
        }
        let mut on = false;
        self.change_parts(|parts| {
            on = parts.off.remove(source);
            if !on {
                parts.off.insert(source.to_string());
            }
        })?;
        self.app.flash = Some(format!(
            "{} from the next message, in this thread",
            if on { "On" } else { "Off" }
        ));
        Ok(())
    }

    pub(in crate::tui::controller) fn change_paths(
        &mut self,
        change: impl FnOnce(&mut Vec<String>),
    ) -> Result<(), String> {
        let (thread, root) = self.context_thread()?;
        let parts = thread.prompt_parts;
        let mut paths: Vec<String> = parts.pins.iter().map(|p| p.path.clone()).collect();
        change(&mut paths);
        let next = parts.update(&root, parts.off.clone(), &paths)?;
        self.change_parts(|parts| *parts = next)
    }

    /// Changes the open thread's parts, or those of the next new thread.
    pub(in crate::tui::controller) fn change_parts(
        &mut self,
        change: impl FnOnce(&mut PromptParts),
    ) -> Result<(), String> {
        if self.open.is_some() {
            self.change_thread("change the context", |t| change(&mut t.prompt_parts))?;
        } else {
            change(&mut self.draft_parts);
        }
        if self.app.sheet.is_some() {
            self.refill_context()?;
        }
        Ok(())
    }

    /// Adds a `[context]` note to the next message (after any note already there).
    /// Starts a thread when none is open, as sending does.
    pub(in crate::tui::controller) fn add_context(&mut self, text: &str) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("no context added: the text is empty".to_string());
        }
        self.not_running("add context")?;
        if self.open.is_none() {
            self.new_thread(None)?;
        }
        self.change_thread("add context", |t| t.add_context(text))?;
        self.app
            .transcript
            .notice("context added to your next message (/context shows it)".to_string());
        Ok(())
    }

    // ----- what `.connor.jsonc` gives to every message -----

    /// Opens the `.connor.jsonc` that sets the prefix and suffix here: the nearest one that
    /// has them, else the nearest one, else a new one at the root.
    pub(super) fn edit_meta(&mut self) -> Result<(), String> {
        self.not_running("edit the text around messages")?;
        let (thread, root) = self.context_thread()?;
        let wraps = AgentRunner::preview(&root, &thread, "").wraps;
        let folder = wraps.last().map_or_else(
            || ContextLines::nearest_meta(&root, &thread.scope),
            |wrap| wrap.folder.clone(),
        );
        let path = root.join(&folder).join(META_FILE);
        let text = if path.exists() {
            std::fs::read_to_string(&path)
                .map_err(|err| format!("cannot read `{folder}/{META_FILE}`: {err}"))?
        } else {
            "{\n}\n".to_string()
        };
        self.edit = Some(EditRequest {
            target: EditTarget::Meta { folder },
            text: ContextLines::with_prompt(&text),
        });
        Ok(())
    }

    /// The `.connor.jsonc` of `folder` as it is on disk now, for the in-app editor.
    pub(in crate::tui::controller) fn meta_file_text(
        &self,
        folder: &str,
    ) -> Result<String, String> {
        let (_, root) = self.context_thread()?;
        let path = root.join(folder).join(META_FILE);
        std::fs::read_to_string(&path)
            .map_err(|err| format!("cannot read `{folder}/{META_FILE}`: {err}"))
    }

    /// Saves the edited `.connor.jsonc` only when Connor can read it.
    pub(super) fn save_meta(&mut self, folder: &str, text: &str) -> Result<(), String> {
        let (_, root) = self.context_thread()?;
        let path = root.join(folder).join(META_FILE);
        let name = if folder == "." {
            META_FILE.to_string()
        } else {
            format!("{folder}/{META_FILE}")
        };
        let old = std::fs::read(&path).ok();
        let write = |bytes: &[u8]| {
            std::fs::write(&path, bytes).map_err(|err| format!("cannot write `{name}`: {err}"))
        };
        write(format!("{}\n", text.trim_end()).as_bytes())?;
        if let Err(err) = ScopeHelpers::read_connor_meta(&root, folder) {
            match old {
                Some(old) => write(&old)?,
                None => std::fs::remove_file(&path)
                    .map_err(|err| format!("cannot remove `{name}`: {err}"))?,
            }
            return Err(format!("not saved, `{name}` would not be valid: {err}"));
        }
        self.app.transcript.notice(format!(
            "saved `{name}`; it counts from the next message{}",
            if root == self.root {
                ""
            } else {
                " of this thread, and for others once you apply this thread's changes"
            }
        ));
        self.show_context()
    }
}

#[cfg(test)]
#[path = "context_test.rs"]
mod tests;
