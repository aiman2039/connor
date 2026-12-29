//! `/context` (#267, #728): what the model reads. First the conversation as it is now, then
//! everything Connor adds, with its switches: the text around each message, the parts of the
//! system prompt, pinned files, and the notes that wait for the next message. Enter opens a
//! text in the in-app editor (`context_edit`).
//!
//! A thread on a CLI instance gets only the waiting notes, and its conversation is only
//! shown: its agent has its own system prompt and keeps the conversation.

use connor_backend::agent::{
    AgentRunner, AgentThread, CliStates, CliUse, ContextItem, PromptParts, PromptPreview,
    ScopePack, ThreadStore,
};
use connor_backend::scope::ScopeHelpers;

use super::Controller;
use super::context_edit::ContextText;
use crate::tui::sheet::{Sheet, SheetItem, SheetKind, SheetRow};
use crate::tui::state::Overlay;
use crate::tui::system::external::{EditRequest, EditTarget};

const META_FILE: &str = ".connor.jsonc";
const USAGE: &str = "use `/context`, `/context add <text>`, `/context clear`, `/context pin <path>`, `/context unpin <path>`, `/context on <part>`, `/context off <part>` or `/context edit`";

/// What `/context …` asks for.
#[derive(Debug, PartialEq, Eq)]
enum ContextAction<'a> {
    View,
    /// `None`: no text given; the in-app editor opens on the notes that wait.
    Add(Option<&'a str>),
    Clear,
    Pin(&'a str),
    Unpin(&'a str),
    /// A part by its name, on or off.
    Switch(&'a str, bool),
    Edit,
}

impl<'a> ContextAction<'a> {
    fn parse(arg: Option<&'a str>) -> Result<Self, String> {
        let arg = arg.map_or("", str::trim);
        let (word, rest) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
        let rest = rest.trim();
        // The `@` of a picked file.
        let path = rest.trim_start_matches('@');
        match word {
            "" => Ok(Self::View),
            "add" => Ok(Self::Add((!rest.is_empty()).then_some(rest))),
            "clear" if rest.is_empty() => Ok(Self::Clear),
            "pin" if !path.is_empty() => Ok(Self::Pin(path)),
            "unpin" if !path.is_empty() => Ok(Self::Unpin(path)),
            "on" if !rest.is_empty() => Ok(Self::Switch(rest, true)),
            "off" if !rest.is_empty() => Ok(Self::Switch(rest, false)),
            "edit" if rest.is_empty() => Ok(Self::Edit),
            _ => Err(format!("`/context {arg}`: {USAGE}")),
        }
    }
}

/// What a row of the context list is, from its id.
#[derive(Debug, PartialEq, Eq)]
enum ContextRow<'a> {
    /// The conversation, as a list of its own.
    History,
    /// A part of the system prompt, or the prefix or suffix, by its source.
    Part(&'a str),
    NewPin,
    Notes,
    NewNote,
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
            "new-note" => Self::NewNote,
            "tools" => Self::Tools,
            "sent" => Self::Sent,
            "edit" => Self::Edit,
            _ => return None,
        })
    }
}

impl Controller {
    pub(super) fn context_command(&mut self, arg: Option<&str>) -> Result<(), String> {
        match ContextAction::parse(arg)? {
            ContextAction::View => {
                self.app.overlay = None;
                self.show_context()
            }
            ContextAction::Add(Some(text)) => self.add_context(text),
            ContextAction::Add(None) => {
                self.not_running("add context")?;
                self.edit_notes()
            }
            ContextAction::Clear => {
                self.change_thread("clear the context", |t| t.replace_context(""))?;
                self.app
                    .transcript
                    .notice("pending context removed".to_string());
                Ok(())
            }
            ContextAction::Pin(path) => self.pin(path),
            ContextAction::Unpin(path) => self.unpin(path),
            ContextAction::Switch(name, on) => self.switch_part(name, on),
            ContextAction::Edit => self.edit_meta(),
        }
    }

    // ----- the list -----

    /// Opens the list, or fills it again at the same row.
    pub(super) fn show_context(&mut self) -> Result<(), String> {
        let (mut thread, root) = self.context_thread()?;
        let cli = self.open.as_ref().and_then(|o| {
            CliStates::instance_of(&o.header.provider)?;
            Some(o.header.model.clone())
        });
        let rows = match cli {
            Some(tool) => ContextLines::cli(
                &tool,
                &thread,
                self.app.status.cli.as_ref().and_then(|c| c.usage),
            ),
            None if self.pack_ready(&root, &mut thread) => {
                ContextLines::rows(&AgentRunner::preview(&root, &thread, ""), &thread)
            }
            None => vec![SheetRow::Text("Reading the code index…".to_string())],
        };
        let at = self
            .app
            .sheet
            .as_ref()
            .filter(|s| s.kind == SheetKind::Context)
            .map_or(0, |s| s.selected);
        let mut sheet = Sheet {
            kind: SheetKind::Context,
            title: "What the model reads".to_string(),
            subtitle: if self.open.is_some() {
                "in this thread"
            } else {
                "in the next new thread"
            }
            .to_string(),
            rows,
            query: None,
            selected: at,
            choice: None,
        };
        sheet.move_by(0);
        self.app.sheet = Some(sheet);
        Ok(())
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
        let sheet = Some(sheet).filter(|s| s.kind == SheetKind::Context)?;
        sheet.picked().map(|item| item.id)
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
            ContextRow::NewPin => return self.open_pin(),
            ContextRow::NewNote => return self.open_note(),
            ContextRow::Edit => return self.edit_meta(),
            ContextRow::Notes => {
                let (thread, _) = self.context_thread()?;
                let notes = thread.pending_context().unwrap_or_default();
                ("With your next message".to_string(), notes)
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

    /// Space: the part on or off; a pinned file is unpinned.
    pub(in crate::tui::controller) fn context_toggle(&mut self) -> Result<(), String> {
        let Some(id) = self.context_row() else {
            return Ok(());
        };
        match ContextRow::of(&id) {
            Some(ContextRow::Part(source)) => {
                if let Some(path) = source.strip_prefix(&PromptParts::pin_source("")) {
                    return self.unpin(path);
                }
                let (thread, _) = self.context_thread()?;
                let on = thread.prompt_parts.off.contains(source);
                self.switch_part(source, on)
            }
            Some(ContextRow::Notes) => {
                Err("`/context clear` removes the notes that wait".to_string())
            }
            _ => Ok(()),
        }
    }

    // ----- changing it -----

    /// Turns a part on or off by its source or by the name in the list.
    fn switch_part(&mut self, name: &str, on: bool) -> Result<(), String> {
        self.not_cli()?;
        let preview = self.context_preview()?;
        let items = preview
            .message
            .iter()
            .map(|(item, _)| item)
            .chain(&preview.items);
        let found = items.clone().find(|item| {
            item.source.eq_ignore_ascii_case(name)
                || ContextLines::label(item).eq_ignore_ascii_case(name)
        });
        let item = found.ok_or_else(|| {
            let names: Vec<&str> = items
                .filter(|i| PromptParts::toggleable(i))
                .map(|i| i.source.as_str())
                .collect();
            format!("no part `{name}`; the parts are: {}", names.join(", "))
        })?;
        if !PromptParts::toggleable(item) {
            return Err(format!(
                "{} is always sent: the agent needs it",
                ContextLines::label(item)
            ));
        }
        let (source, label) = (item.source.clone(), ContextLines::label(item));
        self.change_parts(|parts| {
            if on {
                parts.off.remove(&source);
            } else {
                parts.off.insert(source);
            }
        })?;
        self.app.flash = Some(format!(
            "{label} is {} from the next message",
            if on { "on" } else { "off" }
        ));
        Ok(())
    }

    pub(super) fn pin(&mut self, path: &str) -> Result<(), String> {
        self.not_cli()?;
        self.change_paths(|paths| paths.push(path.to_string()))?;
        self.show_context()?;
        self.app.flash = Some(format!("Pinned {path}: it goes with every message"));
        Ok(())
    }

    fn unpin(&mut self, path: &str) -> Result<(), String> {
        self.not_cli()?;
        let (thread, _) = self.context_thread()?;
        if !thread.prompt_parts.pins.iter().any(|p| p.path == path) {
            return Err(format!("`{path}` is not pinned"));
        }
        self.change_paths(|paths| paths.retain(|p| p != path))?;
        self.app.flash = Some(format!("Unpinned {path}"));
        Ok(())
    }

    fn not_cli(&self) -> Result<(), String> {
        match &self.open {
            Some(open) if Self::is_cli(&open.header) => {
                Err(ContextLines::cli_reason(&open.header.model))
            }
            _ => Ok(()),
        }
    }

    fn change_paths(&mut self, change: impl FnOnce(&mut Vec<String>)) -> Result<(), String> {
        let (thread, root) = self.context_thread()?;
        let parts = thread.prompt_parts;
        let mut paths: Vec<String> = parts.pins.iter().map(|p| p.path.clone()).collect();
        change(&mut paths);
        let next = parts.update(&root, parts.off.clone(), &paths)?;
        self.change_parts(|parts| *parts = next)
    }

    /// Changes the open thread's parts, or those of the next new thread.
    pub(super) fn change_parts(
        &mut self,
        change: impl FnOnce(&mut PromptParts),
    ) -> Result<(), String> {
        if self.open.is_some() {
            self.change_thread("change the context", |t| change(&mut t.prompt_parts))?;
        } else {
            change(&mut self.draft_parts);
        }
        if self.app.sheet.is_some() {
            self.show_context()?;
        }
        Ok(())
    }

    /// Adds a `[context]` note to the next message (after any note already there).
    /// Starts a thread when none is open, as sending does.
    pub(super) fn add_context(&mut self, text: &str) -> Result<(), String> {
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

    // ----- the text around messages -----

    /// Opens the `.connor.jsonc` that sets the prefix and suffix here: the nearest one that
    /// has them, else the nearest one, else a new one at the root.
    pub(super) fn edit_meta(&mut self) -> Result<(), String> {
        self.not_cli()?;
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

/// Rows and names of the context list.
pub(super) struct ContextLines;

impl ContextLines {
    /// The conversation, then what goes with every message (the biggest part of the cost),
    /// then what the user can add.
    fn rows(preview: &PromptPreview, thread: &AgentThread) -> Vec<SheetRow> {
        let around: u64 = preview
            .message
            .iter()
            .filter(|(item, _)| !item.off)
            .map(|(item, _)| item.tokens)
            .sum();
        // The summary is sent there too, but it is a part of the conversation.
        let summary = |item: &&ContextItem| item.source == "summary";
        let summed: u64 = preview.items.iter().filter(summary).map(|i| i.tokens).sum();
        let system = preview.total_tokens.saturating_sub(summed);
        let mut rows = ContextText::group(thread, None);
        rows.extend([
            SheetRow::Total(
                "What Connor adds".to_string(),
                format!(
                    "{} tokens",
                    Self::tokens(system + preview.tools_tokens + around)
                ),
            ),
            SheetRow::Item(SheetItem {
                id: "tools".to_string(),
                label: format!("{} tools", preview.tools.len()),
                hint: Self::tokens(preview.tools_tokens),
                ..SheetItem::default()
            }),
            Self::act("sent", "See it as the model gets it"),
            SheetRow::Total("System prompt".to_string(), Self::tokens(system)),
        ]);
        let parts = preview.items.iter().filter(|i| !i.pin && !summary(i));
        rows.extend(parts.map(Self::part));
        rows.extend(preview.items.iter().filter(|i| i.pin).map(Self::part));
        rows.push(Self::act("new-pin", "+ Pin a file"));
        rows.push(SheetRow::Total(
            "Around your message".to_string(),
            if around == 0 {
                String::new()
            } else {
                Self::tokens(around)
            },
        ));
        rows.extend(preview.message.iter().map(|(item, _)| Self::part(item)));
        rows.push(Self::act(
            "edit",
            if preview.message.is_empty() {
                "+ Add text before or after"
            } else {
                "Edit this text"
            },
        ));
        rows.extend(Self::notes(thread));
        if !preview.prompt_hooks.is_empty() {
            rows.push(SheetRow::Text(format!(
                "Hooks that run when you send: {}",
                preview.prompt_hooks.join(", ")
            )));
        }
        rows
    }

    /// A thread whose agent is another command-line tool.
    fn cli(tool: &str, thread: &AgentThread, used: Option<CliUse>) -> Vec<SheetRow> {
        let mut rows = ContextText::group(thread, used);
        rows.push(SheetRow::Head("What Connor adds".to_string()));
        rows.push(SheetRow::Text(Self::cli_reason(tool)));
        rows.extend(Self::notes(thread));
        rows
    }

    fn cli_reason(tool: &str) -> String {
        format!(
            "This thread runs in {tool}, which uses its own instructions and keeps the conversation. Connor sends it no system prompt, puts no text around your messages, and can show the conversation but not change it."
        )
    }

    fn notes(thread: &AgentThread) -> Vec<SheetRow> {
        let mut rows = vec![SheetRow::Head("Only with your next message".to_string())];
        if let Some(notes) = thread.pending_context() {
            let first = notes.lines().find(|l| !l.trim().is_empty());
            rows.push(SheetRow::Item(SheetItem {
                id: "notes".to_string(),
                label: crate::tui::view::lines::LineHelpers::cut(first.unwrap_or_default(), 60),
                ..SheetItem::default()
            }));
        }
        rows.push(Self::act("new-note", "+ Add a note"));
        rows
    }

    fn act(id: &str, label: &str) -> SheetRow {
        SheetRow::Item(SheetItem {
            id: id.to_string(),
            label: label.to_string(),
            ..SheetItem::default()
        })
    }

    fn part(item: &ContextItem) -> SheetRow {
        let fixed = !item.pin && !PromptParts::toggleable(item);
        SheetRow::Item(SheetItem {
            id: format!("part:{}", item.source),
            label: Self::label(item),
            value: match (item.pin, fixed) {
                (true, _) => "pinned",
                (_, true) => "always on",
                _ => "",
            }
            .to_string(),
            hint: Self::tokens(item.tokens),
            dim: item.off,
            on: Some(!item.off),
            ..SheetItem::default()
        })
    }

    /// Tokens of `text`, as the backend estimates them.
    pub fn estimate(text: &str) -> u64 {
        (text.chars().count() as u64).div_ceil(4)
    }

    /// `2561` → `2,561`: an estimate.
    pub fn tokens(tokens: u64) -> String {
        super::model::StatusLines::tokens(tokens)
    }

    /// A part's name for people.
    fn label(item: &ContextItem) -> String {
        if let Some(path) = item.source.strip_prefix(&PromptParts::pin_source("")) {
            return path.to_string();
        }
        let known = match item.source.as_str() {
            "message prefix" => "Text before your message",
            "message suffix" => "Text after your message",
            "system prefix" => "Text before the system prompt",
            "system suffix" => "Text after the system prompt",
            "instructions" => "Connor's instructions",
            "plan mode" => "Plan mode",
            "goal" => "The goal of the thread",
            "summary" => "Summary of earlier messages",
            "component statements" => "Rules it must keep",
            "pack: about" => "What this folder is for",
            "pack: spec" => "Its notes (.connor.md and .connor.jsonc)",
            "pack: children" => "Folders below it",
            "pack: edges" => "What it uses and what uses it",
            "pack: public API" => "Its public API",
            "pack: findings" => "Open problems in the notes",
            other => return other.to_string(),
        };
        known.to_string()
    }

    /// The nearest folder above `scope` with a `.connor.jsonc`, else the root.
    fn nearest_meta(root: &std::path::Path, scope: &str) -> String {
        let mut folder = std::path::Path::new(scope);
        loop {
            if folder.as_os_str().is_empty() || folder == std::path::Path::new(".") {
                return ".".to_string();
            }
            if root.join(folder).join(META_FILE).exists() {
                return folder.to_string_lossy().into_owned();
            }
            match folder.parent() {
                Some(parent) => folder = parent,
                None => return ".".to_string(),
            }
        }
    }

    /// The file with an empty `prompt` to fill in when it has none.
    fn with_prompt(text: &str) -> String {
        if text.contains("\"prompt\"") {
            return text.to_string();
        }
        let prompt = "{\n  // Text Connor puts before and after every message you send.\n  \"prompt\": {\n    \"userPrefix\": \"\",\n    \"userSuffix\": \"\"\n  },";
        // The first `{` that is not in a comment line.
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            if !line.trim_start().starts_with("//")
                && let Some(brace) = line.find('{')
            {
                let (before, after) = text.split_at(at + brace);
                return format!("{before}{prompt}{}", &after[1..]);
            }
            at += line.len();
        }
        text.to_string()
    }
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
