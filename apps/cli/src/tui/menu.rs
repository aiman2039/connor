//! The `/` menu: every command by what it does, the common ones first, found by its
//! name or by plain words. The command catalog runs them; this table only names them for people.

use std::collections::HashMap;

use connor_backend::commands::{CommandHelpers, CommandSpec, CustomCommandSet};

use super::sheet::{SheetItem, SheetRow};

/// One thing to do.
struct MenuEntry {
    /// The command line without its `/`.
    line: &'static str,
    title: &'static str,
    /// More words that find it.
    words: &'static str,
}

const fn entry(line: &'static str, title: &'static str, words: &'static str) -> MenuEntry {
    MenuEntry { line, title, words }
}

/// What a bare `/` starts with. The first one only opens a list: `/` and Enter by
/// accident change nothing.
const FIRST: &[&str] = &[
    "model",
    "review",
    "worktree apply",
    "rewind",
    "plan",
    "context",
    "permissions",
];

const ENTRIES: &[MenuEntry] = &[
    // This thread
    entry(
        "rewind",
        "Go back to an earlier reply",
        "undo previous revert",
    ),
    entry(
        "fork",
        "Try something else in a copy",
        "branch duplicate split",
    ),
    entry(
        "plan",
        "Plan first, without editing",
        "mode read only leave exit stop edit",
    ),
    entry(
        "compact",
        "Shorten the history",
        "tokens context compress shrink",
    ),
    entry(
        "context",
        "See and edit what the model reads",
        "conversation history messages system prompt prefix suffix rules pin files adds",
    ),
    entry("pwd", "Show the working directory", "path folder"),
    entry(
        "trace",
        "Inspect past calls and replies",
        "session inspector prompts context history",
    ),
    entry("branch", "Show the Git branch", "checkout"),
    entry("goal", "Show or change the goal", "aim task"),
    entry("summary", "Read the summary of earlier messages", ""),
    entry("summary edit", "Edit the summary of earlier messages", ""),
    entry("handoff", "Continue in a fresh thread", "new clean restart"),
    entry(
        "queue",
        "Messages that wait for the run",
        "send add later drop pending",
    ),
    entry("copy", "Copy the last reply", "clipboard"),
    entry("export", "Save the thread as Markdown", "file write"),
    entry("clear", "Clear the context", "context messages empty"),
    entry("editor", "Write in your editor", "vim external"),
    // Changes
    entry(
        "review",
        "Review these changes",
        "find bugs problems findings",
    ),
    entry(
        "check",
        "Check the project rules",
        "lint verify architecture",
    ),
    entry(
        "worktree apply",
        "Apply to your main checkout",
        "merge land finish cherry-pick",
    ),
    entry(
        "diff",
        "Look at the changes",
        "files edits undo discard revert",
    ),
    entry(
        "bisect",
        "Decide open questions one by one",
        "review queue answer split",
    ),
    entry(
        "worktree",
        "Where this thread's copy is",
        "folder branch base",
    ),
    entry(
        "worktree remove",
        "Remove this thread's copy",
        "delete folder branch stays",
    ),
    entry("run", "Start or stop the project", "dev server script"),
    // Threads
    entry("threads", "Open the thread list", "switch find sidebar"),
    entry("new", "Start a new thread", "conversation chat"),
    entry("fleet", "Threads that need you or work", "waiting blocked"),
    entry(
        "requests",
        "Change requests from other threads",
        "accept dismiss",
    ),
    entry(
        "orchestrate",
        "Start a thread that leads others",
        "lead children parallel spawn",
    ),
    entry(
        "issue",
        "Start from a GitHub issue or pull request",
        "ticket pr",
    ),
    entry(
        "wake",
        "Wake this lead when its threads end",
        "children notify",
    ),
    entry("rename", "Rename this thread", "title name"),
    entry("archive", "Hide this thread from the list", "remove close"),
    entry("archive show", "Show hidden threads", "archived list"),
    entry("delete", "Delete this thread", "remove destroy"),
    // Project
    entry(
        "components",
        "Start in one part of the project",
        "folder scope module",
    ),
    entry("spec", "Read this component's notes", "connor.md document"),
    entry("spec edit", "Edit this component's notes", "connor.md"),
    entry(
        "init",
        "Write this component's notes from the code",
        "connor.md generate draft",
    ),
    entry(
        "init --auto --refresh",
        "Preview updates to all component notes",
        "egm repository refresh",
    ),
    entry(
        "init --stop",
        "Stop the update of all component notes",
        "cancel refresh",
    ),
    entry("feedback", "Your past decisions", "log approvals history"),
    // Settings
    entry("model", "Model", "provider switch claude gpt cli"),
    entry("effort", "Effort", "thinking reasoning"),
    entry("window", "Context window", "tokens compact size limit"),
    entry(
        "permissions",
        "What Connor may do without asking",
        "auto ask allow rules commands",
    ),
    entry(
        "status",
        "Tokens, cost and sandbox",
        "usage price information",
    ),
    entry("memory", "Show or add repo memory", "remember list add"),
    entry("providers", "Where the API keys come from", "accounts"),
    entry("login", "Add an API key", "sign in"),
    entry("logout", "Forget an API key", "sign out"),
    entry(
        "scope",
        "Folders this thread may edit",
        "allowed always revoke grants",
    ),
    entry("mcp", "MCP servers and their tools", "restart"),
    entry("hooks", "Hooks and their last results", "scripts"),
    entry(
        "terminal-setup",
        "Make Shift+Enter add a line",
        "keyboard newline",
    ),
    entry("help", "Keys and commands", "shortcuts manual"),
    entry("quit", "Quit Connor", "exit close leave"),
];

/// What the menu shows.
pub struct MenuInput<'a> {
    /// The text after the `/`.
    pub query: &'a str,
    pub custom: &'a CustomCommandSet,
    /// Current values, by command line (`model`, `plan`).
    pub values: &'a HashMap<&'static str, String>,
    /// A thread is open.
    pub thread: bool,
}

pub struct MenuHelpers;

impl MenuHelpers {
    /// Every command, or the ones that match; the id of each item is its command line
    /// without the `/`.
    pub fn rows(input: &MenuInput<'_>) -> Vec<SheetRow> {
        let query = input.query.trim().to_lowercase();
        if !query.is_empty() {
            return Self::search(input, &query);
        }
        let mut items: Vec<SheetItem> = ENTRIES
            .iter()
            .map(|entry| Self::item(input, entry))
            .chain(Self::custom(input.custom))
            .collect();
        // What needs a thread goes last while there is none.
        items.sort_by_key(|item| {
            let first = FIRST.iter().position(|line| *line == item.id);
            (item.dim, first.unwrap_or(FIRST.len()))
        });
        items.into_iter().map(SheetRow::Item).collect()
    }

    /// Matches, best first: the command's name, then its title, then any of its words.
    fn search(input: &MenuInput<'_>, query: &str) -> Vec<SheetRow> {
        let mut found: Vec<(usize, SheetItem)> = ENTRIES
            .iter()
            .map(|entry| Self::item(input, entry))
            .chain(Self::custom(input.custom))
            .filter_map(|item| Some((Self::rank(&item, query)?, item)))
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        found
            .into_iter()
            .map(|(_, item)| SheetRow::Item(item))
            .collect()
    }

    fn rank(item: &SheetItem, query: &str) -> Option<usize> {
        let aliases = Self::spec(&item.id)
            .filter(|spec| spec.name == item.id)
            .map_or(&[][..], |spec| spec.aliases);
        if item.id == query || aliases.contains(&query) {
            return Some(0);
        }
        if item.id.starts_with(query) {
            return Some(1);
        }
        if aliases.iter().any(|a| a.starts_with(query)) {
            return Some(2);
        }
        let title = item.label.to_lowercase();
        let words = |text: &str, word: &str| {
            text.split(|c: char| !c.is_alphanumeric())
                .any(|w| w.starts_with(word))
        };
        if query.split_whitespace().all(|w| words(&title, w)) {
            return Some(3);
        }
        let all = format!("{title} {} {}", item.id, item.words.to_lowercase());
        query
            .split_whitespace()
            .all(|w| words(&all, w))
            .then_some(4)
    }

    fn item(input: &MenuInput<'_>, entry: &MenuEntry) -> SheetItem {
        let MenuEntry { line, title, words } = entry;
        SheetItem {
            id: (*line).to_string(),
            label: if *line == "plan" && input.values.get(line).is_some_and(|v| v == "on") {
                "Leave plan mode, let Connor edit".to_string()
            } else {
                (*title).to_string()
            },
            value: input.values.get(line).cloned().unwrap_or_default(),
            hint: format!("/{line}"),
            words: (*words).to_string(),
            dim: !input.thread && Self::needs_thread(entry),
            ..SheetItem::default()
        }
    }

    fn custom(custom: &CustomCommandSet) -> Vec<SheetItem> {
        custom
            .commands
            .iter()
            .map(|c| SheetItem {
                id: c.name.clone(),
                label: format!("(custom) {}", c.summary()),
                hint: format!("/{}", c.name),
                ..SheetItem::default()
            })
            .collect()
    }

    fn needs_thread(entry: &MenuEntry) -> bool {
        // Plan mode and the context can be set for the next thread.
        !matches!(entry.line, "plan" | "context")
            && Self::spec(entry.line).is_some_and(|spec| spec.needs_thread)
    }

    /// The catalog's command for a command line.
    pub fn spec(line: &str) -> Option<&'static CommandSpec> {
        CommandHelpers::find(line.split_whitespace().next()?)
    }

    /// The first word of `text` (without its `/`) is a command.
    pub fn known(text: &str, custom: &CustomCommandSet) -> bool {
        text.split_whitespace()
            .next()
            .is_some_and(|name| Self::spec(name).is_some() || custom.find(name).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::sheet::SheetHelpers;
    use connor_backend::commands::Surface;

    fn ids(query: &str, thread: bool) -> Vec<String> {
        let rows = MenuHelpers::rows(&MenuInput {
            query,
            custom: &CustomCommandSet::default(),
            values: &HashMap::new(),
            thread,
        });
        SheetHelpers::items(&rows).map(|i| i.id.clone()).collect()
    }

    #[test]
    fn every_command_of_the_catalog_has_a_menu_entry() {
        let all = ids("", true);
        for spec in CommandHelpers::catalog() {
            if spec.surfaces.has(Surface::Tui) {
                assert!(all.iter().any(|id| id == spec.name), "/{}", spec.name);
            }
        }
        for id in &all {
            assert!(MenuHelpers::spec(id).is_some(), "no command for `{id}`");
        }
    }

    #[test]
    fn plain_words_and_names_find_a_command() {
        assert_eq!(ids("undo", true)[0], "rewind");
        assert_eq!(ids("exit", true)[0], "quit");
        assert_eq!(ids("go back", true), ["rewind"]);
        assert_eq!(ids("mo", true)[0], "model");
        assert_eq!(ids("prefix", true), ["context"]);
        assert_eq!(ids("delete", true)[0], "delete");
        assert!(ids("zzz", true).is_empty());
    }

    #[test]
    fn the_common_commands_come_first_and_what_needs_a_thread_last() {
        let all = ids("", true);
        assert_eq!(&all[..FIRST.len()], FIRST);
        let idle = ids("", false);
        assert_eq!(idle.len(), all.len());
        assert_eq!(idle[..4], ["model", "plan", "context", "permissions"]);
        let at = |id: &str| idle.iter().position(|i| i == id);
        assert!(at("rewind") > at("quit"), "{idle:?}");
    }
}
