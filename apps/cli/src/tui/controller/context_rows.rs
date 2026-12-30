//! Rows, names and texts of the `/context` lists: what goes with the messages, what is
//! there already, the parts of Connor's own prompt, and the conversation.

use std::path::Path;

use connor_backend::agent::{
    AgentThread, CliUse, ContextItem, HistoryPart, HistoryPlace, KeptFor, Lasting, LastingFrom,
    MESSAGE_PREFIX, MESSAGE_SUFFIX, PromptParts, PromptPreview, ScopePack,
};
use connor_backend::llm::{ContentBlock, Role};
use connor_backend::scope::{PromptWrap, UserHome};

use super::commands::StatusLines;
use crate::tui::sheet::{SheetItem, SheetRow};
use crate::tui::view::lines::LineHelpers;
use crate::tui::view::steps::Steps;

const META_FILE: &str = ".connor.jsonc";
/// The most of a message that its row shows.
const ROW_CHARS: usize = 100;

/// What the context list shows.
pub(super) struct ContextInput<'a> {
    pub thread: &'a AgentThread,
    /// What goes with every message.
    pub lasting: &'a [Lasting],
    /// The text around each message, the parts that are off too.
    pub wrap: &'a PromptWrap,
    pub model: ContextModel<'a>,
    /// The scope context pack of a CLI thread; `None` while the code index is read.
    pub pack: Option<&'a ScopePack>,
}

/// Who reads it.
pub(super) enum ContextModel<'a> {
    /// A model of Connor's own loop; `None` while the code index is read.
    Api(Option<&'a PromptPreview>),
    /// An agent CLI, with the size of its session.
    Cli(Option<CliUse>),
}

/// Rows and names of the context list.
pub(super) struct ContextLines;

impl ContextLines {
    /// By how long it holds: the next message, this thread, every thread; then what is
    /// there already. A group of the user without a row is left out.
    pub fn rows(input: &ContextInput<'_>) -> Vec<SheetRow> {
        let total = |title: &str, says: &str| SheetRow::Total(title.to_string(), says.to_string());
        let mut rows = vec![
            Self::act("new-text", "+ Add text"),
            Self::act("new-pin", "+ Add a file"),
        ];
        if let Some(notes) = input.thread.pending_context() {
            rows.push(total("NEXT MESSAGE ONLY", "then it is removed"));
            rows.push(SheetRow::Item(SheetItem {
                id: "notes".to_string(),
                label: Self::first_line(&notes),
                hint: Self::tokens(Self::estimate(&notes)),
                ..SheetItem::default()
            }));
        }
        let of = |from: &[LastingFrom]| -> Vec<SheetRow> {
            let parts = input.lasting.iter().filter(|p| from.contains(&p.from));
            parts.map(Self::lasting).collect()
        };
        for (title, says, from) in [
            (
                "THIS THREAD",
                "until you remove it",
                &[LastingFrom::Text, LastingFrom::Pin][..],
            ),
            (
                "EVERY THREAD, THIS PROJECT",
                "only you",
                &[LastingFrom::Kept(KeptFor::Project)],
            ),
            (
                "EVERY PROJECT",
                "only you",
                &[LastingFrom::Kept(KeptFor::Everywhere)],
            ),
        ] {
            let parts = of(from);
            if !parts.is_empty() {
                rows.push(total(title, says));
                rows.extend(parts);
            }
        }

        rows.push(total("EVERYONE IN THE REPO", META_FILE));
        for (source, says, text) in [
            (MESSAGE_PREFIX, "Before", &input.wrap.user_prefix),
            (MESSAGE_SUFFIX, "After", &input.wrap.user_suffix),
        ] {
            if !text.is_empty() {
                rows.push(Self::switch(
                    source,
                    format!("{says}: \"{}\"", Self::first_line(text)),
                    &Switch {
                        value: "",
                        hint: Self::tokens(Self::estimate(text)),
                        off: input.thread.prompt_parts.off.contains(source),
                    },
                ));
            }
        }
        rows.extend(of(&[LastingFrom::Project]));
        rows.push(Self::act("edit", "Edit .connor.jsonc"));

        rows.push(SheetRow::Head("ALREADY THERE".to_string()));
        let used = match &input.model {
            ContextModel::Cli(used) => *used,
            ContextModel::Api(_) => None,
        };
        rows.extend(ContextText::group(input.thread, used));
        if let ContextModel::Api(preview) = &input.model {
            rows.push(SheetRow::Item(SheetItem {
                id: "parts".to_string(),
                label: "Connor's instructions, rules and tools".to_string(),
                hint: preview.map_or("reading…".to_string(), |p| {
                    Self::tokens(Self::own_tokens(p))
                }),
                ..SheetItem::default()
            }));
        }
        // An agent CLI has its own prompt and tools: Connor sends it the scope context
        // pack as a context block, and cannot see its file reads (#960).
        if let ContextModel::Cli(_) = &input.model {
            rows.push(SheetRow::Head("WHAT CONNOR SENDS".to_string()));
            match input.pack {
                None => rows.push(SheetRow::Text("Scope context pack: reading…".to_string())),
                Some(pack) => {
                    for (source, text) in pack.parts() {
                        let item = ContextItem {
                            source: source.clone(),
                            tokens: Self::estimate(&text),
                            rule: false,
                            pack: true,
                            pin: false,
                            off: input.thread.prompt_parts.off.contains(&source),
                        };
                        rows.push(Self::part(&item));
                    }
                }
            }
            rows.push(SheetRow::Text(
                "The agent CLI keeps its own prompt, tools and file reads: Connor cannot see them, and cannot add a folder's local rules before it edits there."
                    .to_string(),
            ));
        }
        rows
    }

    /// What Connor's own prompt and tools take, without what the list shows elsewhere.
    fn own_tokens(preview: &PromptPreview) -> u64 {
        let parts = preview.items.iter().filter(|i| Self::own(i) && !i.off);
        preview.tools_tokens + parts.map(|i| i.tokens).sum::<u64>()
    }

    fn own(item: &ContextItem) -> bool {
        !item.pin && item.source != "summary"
    }

    /// The parts of Connor's own prompt, and its tools.
    pub fn own_rows(preview: &PromptPreview) -> Vec<SheetRow> {
        let mut rows = vec![
            SheetRow::Item(SheetItem {
                id: "tools".to_string(),
                label: format!("{} tools", preview.tools.len()),
                hint: Self::tokens(preview.tools_tokens),
                ..SheetItem::default()
            }),
            Self::act("sent", "See all of it as the model gets it"),
            SheetRow::Head("System prompt".to_string()),
        ];
        rows.extend(
            preview
                .items
                .iter()
                .filter(|i| Self::own(i))
                .map(Self::part),
        );
        if !preview.prompt_hooks.is_empty() {
            rows.push(SheetRow::Text(format!(
                "Hooks that run when you send: {}",
                preview.prompt_hooks.join(", ")
            )));
        }
        rows
    }

    fn first_line(text: &str) -> String {
        let first = text.lines().find(|l| !l.trim().is_empty());
        LineHelpers::cut(first.unwrap_or_default().trim(), ROW_CHARS)
    }

    fn lasting(part: &Lasting) -> SheetRow {
        let file = part.is_file();
        let (value, hint) = match &part.text {
            Ok(_) if !file => ("", Self::tokens(Self::estimate(&part.name))),
            Ok(text) => ("file", Self::tokens(Self::estimate(text))),
            Err(_) => ("cannot be read", String::new()),
        };
        Self::switch(
            &part.source,
            Self::first_line(&Self::short(&part.name)),
            &Switch {
                value,
                hint,
                off: part.off,
            },
        )
    }

    /// A path in the home folder starts with `~`.
    fn short(name: &str) -> String {
        let home = UserHome::dir();
        let inside = home.and_then(|home| {
            Some(
                Path::new(name)
                    .strip_prefix(home)
                    .ok()?
                    .display()
                    .to_string(),
            )
        });
        inside.map_or_else(|| name.to_string(), |rest| format!("~/{rest}"))
    }

    /// A row that Space turns on and off.
    fn switch(source: &str, label: String, says: &Switch<'_>) -> SheetRow {
        SheetRow::Item(SheetItem {
            id: format!("part:{source}"),
            label,
            value: if says.off { "off" } else { says.value }.to_string(),
            hint: says.hint.clone(),
            dim: says.off,
            ..SheetItem::default()
        })
    }

    pub fn act(id: &str, label: &str) -> SheetRow {
        SheetRow::Item(SheetItem {
            id: id.to_string(),
            label: label.to_string(),
            ..SheetItem::default()
        })
    }

    pub fn part(item: &ContextItem) -> SheetRow {
        let fixed = !PromptParts::toggleable(item);
        SheetRow::Item(SheetItem {
            id: format!("part:{}", item.source),
            label: Self::label(item),
            value: if fixed { "always on" } else { "" }.to_string(),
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
        StatusLines::tokens(tokens)
    }

    /// A part's name for people.
    pub fn label(item: &ContextItem) -> String {
        let known = match item.source.as_str() {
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
    pub fn nearest_meta(root: &std::path::Path, scope: &str) -> String {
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
    pub fn with_prompt(text: &str) -> String {
        if text.contains("\"prompt\"") {
            return text.to_string();
        }
        let prompt = "{\n  // Goes with every message of every thread: text before and after it, and files.\n  \"prompt\": {\n    \"userPrefix\": \"\",\n    \"userSuffix\": \"\",\n    \"files\": []\n  },";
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

/// What a [`ContextLines::switch`] row says at its right.
struct Switch<'a> {
    value: &'a str,
    hint: String,
    off: bool,
}

/// Rows and texts of the conversation.
pub(super) struct ContextText;

impl ContextText {
    /// The conversation as one row, and its summary. An agent CLI counts its own session.
    pub fn group(thread: &AgentThread, cli: Option<CliUse>) -> Vec<SheetRow> {
        let parts = thread.history();
        let said: u64 = parts.iter().map(|p| p.tokens).sum();
        let sum = match cli {
            Some(used) => ContextLines::tokens(used.context),
            None => ContextLines::tokens(said),
        };
        let mut rows = Vec::new();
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
            let mut label = format!("Conversation: {}", count(texts, "message"));
            if steps > 0 {
                label.push_str(&format!(", {}", count(steps, "step")));
            }
            rows.push(SheetRow::Item(SheetItem {
                id: "history".to_string(),
                label,
                hint: sum,
                ..SheetItem::default()
            }));
        }
        let summary = thread.summary.as_deref().filter(|s| !s.trim().is_empty());
        rows.extend(summary.map(|summary| {
            SheetRow::Item(SheetItem {
                id: "part:summary".to_string(),
                label: "Summary of earlier messages".to_string(),
                hint: ContextLines::tokens(ContextLines::estimate(summary)),
                ..SheetItem::default()
            })
        }));
        rows
    }

    pub fn history_rows(thread: &AgentThread) -> Vec<SheetRow> {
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

    pub fn place(id: &str) -> Option<HistoryPlace> {
        let (message, at) = id.split_once(':')?;
        Some(HistoryPlace {
            message: message.parse().ok()?,
            at: at.parse().ok()?,
        })
    }

    /// What a row says, and what else finds it.
    pub fn label(part: &HistoryPart<'_>) -> (String, String) {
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

    pub fn in_folder(folder: &str, name: &str) -> String {
        if folder == "." || folder.is_empty() {
            name.to_string()
        } else {
            format!("{folder}/{name}")
        }
    }
}
