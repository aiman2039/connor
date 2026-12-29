//! Rows, names and texts of the `/context` lists: what the model reads, and the conversation.

use std::path::Path;

use connor_backend::agent::{
    AgentThread, CliUse, ContextItem, HistoryPart, HistoryPlace, PromptParts, PromptPreview,
};
use connor_backend::llm::{ContentBlock, Role};

use super::commands::StatusLines;
use crate::tui::sheet::{SheetItem, SheetRow};
use crate::tui::view::lines::LineHelpers;
use crate::tui::view::steps::Steps;

const META_FILE: &str = ".connor.jsonc";
/// The most of a message that its row shows.
const ROW_CHARS: usize = 100;

/// Rows and names of the context list.
pub(super) struct ContextLines;

impl ContextLines {
    /// The conversation, then what goes with every message (the biggest part of the cost),
    /// then what the user can add.
    pub fn rows(preview: &PromptPreview, thread: &AgentThread) -> Vec<SheetRow> {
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
    pub fn cli(tool: &str, thread: &AgentThread, used: Option<CliUse>) -> Vec<SheetRow> {
        let mut rows = ContextText::group(thread, used);
        rows.push(SheetRow::Head("What Connor adds".to_string()));
        rows.push(SheetRow::Text(Self::cli_reason(tool)));
        rows.extend(Self::notes(thread));
        rows
    }

    pub fn cli_reason(tool: &str) -> String {
        format!(
            "This thread runs in {tool}, which uses its own instructions and keeps the conversation. Connor sends it no system prompt, puts no text around your messages, and can show the conversation but not change it."
        )
    }

    pub fn notes(thread: &AgentThread) -> Vec<SheetRow> {
        let mut rows = vec![SheetRow::Head("Only with your next message".to_string())];
        if let Some(notes) = thread.pending_context() {
            let first = notes.lines().find(|l| !l.trim().is_empty());
            rows.push(SheetRow::Item(SheetItem {
                id: "notes".to_string(),
                label: LineHelpers::cut(first.unwrap_or_default(), 60),
                ..SheetItem::default()
            }));
        }
        rows.push(Self::act("new-note", "+ Add a note"));
        rows
    }

    pub fn act(id: &str, label: &str) -> SheetRow {
        SheetRow::Item(SheetItem {
            id: id.to_string(),
            label: label.to_string(),
            ..SheetItem::default()
        })
    }

    pub fn part(item: &ContextItem) -> SheetRow {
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
        StatusLines::tokens(tokens)
    }

    /// A part's name for people.
    pub fn label(item: &ContextItem) -> String {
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

    pub fn read(root: &Path, path: &str) -> Result<String, String> {
        std::fs::read_to_string(root.join(path))
            .map_err(|err| format!("cannot read `{path}`: {err}"))
    }
}
