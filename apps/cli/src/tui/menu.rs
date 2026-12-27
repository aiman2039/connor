//! The `/` menu: every command by what it does, grouped, found by its name or by plain
//! words. The command catalog runs them; this table only names them for people.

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
    /// Shown before anything is typed.
    top: bool,
}

const fn top(line: &'static str, title: &'static str, words: &'static str) -> MenuEntry {
    MenuEntry {
        line,
        title,
        words,
        top: true,
    }
}

const fn more(line: &'static str, title: &'static str, words: &'static str) -> MenuEntry {
    MenuEntry {
        line,
        title,
        words,
        top: false,
    }
}

const SECTIONS: &[(&str, &[MenuEntry])] = &[
    (
        "This thread",
        &[
            top(
                "rewind",
                "Go back to an earlier reply",
                "undo previous revert",
            ),
            top(
                "fork",
                "Try something else in a copy",
                "branch duplicate split",
            ),
            top(
                "plan",
                "Plan first, without editing",
                "mode read only leave exit stop edit",
            ),
            top(
                "compact",
                "Shorten the history",
                "tokens context compress shrink",
            ),
            top(
                "context",
                "See and change what Connor adds",
                "system prompt prefix suffix rules pin files",
            ),
            more("goal", "Show or change the goal", "aim task"),
            more("summary", "Read the summary of earlier messages", ""),
            more("summary edit", "Edit the summary of earlier messages", ""),
            more("handoff", "Continue in a fresh thread", "new clean restart"),
            more(
                "queue",
                "Messages that wait for the run to end",
                "send drop pending",
            ),
            more("copy", "Copy the last reply", "clipboard"),
            more("export", "Save the thread as Markdown", "file write"),
            more("clear", "Clear the screen", "hide messages empty"),
            more("editor", "Write in your editor", "vim external"),
        ],
    ),
    (
        "Changes",
        &[
            top(
                "review",
                "Review these changes",
                "find bugs problems findings",
            ),
            top(
                "check",
                "Check the project rules",
                "lint verify architecture",
            ),
            top(
                "worktree apply",
                "Apply to your main checkout",
                "merge land finish cherry-pick",
            ),
            more(
                "diff",
                "Look at the changes",
                "files edits undo discard revert",
            ),
            more(
                "bisect",
                "Decide open questions one by one",
                "review queue answer split",
            ),
            more(
                "worktree",
                "Where this thread's copy is",
                "folder branch base",
            ),
            more(
                "worktree remove",
                "Remove this thread's copy",
                "delete folder branch stays",
            ),
            more("run", "Start or stop the project", "dev server script"),
        ],
    ),
    (
        "Threads",
        &[
            more("threads", "Open the thread list", "switch find sidebar"),
            more("new", "Start a new thread", "conversation chat"),
            more("fleet", "Threads that need you or work", "waiting blocked"),
            more(
                "requests",
                "Change requests from other threads",
                "accept dismiss",
            ),
            more(
                "orchestrate",
                "Start a thread that leads others",
                "lead children parallel spawn",
            ),
            more(
                "issue",
                "Start from a GitHub issue or pull request",
                "ticket pr",
            ),
            more(
                "wake",
                "Wake this lead when its threads end",
                "children notify",
            ),
            more("rename", "Rename this thread", "title name"),
            more("archive", "Hide this thread from the list", "remove close"),
            more("archive show", "Show hidden threads", "archived list"),
            more("delete", "Delete this thread", "remove destroy"),
        ],
    ),
    (
        "Project",
        &[
            more(
                "components",
                "Start in one part of the project",
                "folder scope module",
            ),
            more("spec", "Read this component's notes", "connor.md document"),
            more("spec edit", "Edit this component's notes", "connor.md"),
            more(
                "init",
                "Write this component's notes from the code",
                "connor.md generate draft",
            ),
            more("feedback", "Your past decisions", "log approvals history"),
        ],
    ),
    (
        "Settings",
        &[
            top("model", "Model", "provider switch claude gpt cli"),
            top("effort", "Effort", "thinking reasoning"),
            top(
                "permissions",
                "What Connor may do without asking",
                "auto ask allow rules commands",
            ),
            more(
                "status",
                "Tokens, cost and sandbox",
                "usage price information",
            ),
            more("providers", "Where the API keys come from", "accounts"),
            more("login", "Add an API key", "sign in"),
            more("logout", "Forget an API key", "sign out"),
            more(
                "scope",
                "Folders this thread may edit",
                "allowed always revoke grants",
            ),
            more("mcp", "MCP servers and their tools", "restart"),
            more("hooks", "Hooks and their last results", "scripts"),
            more(
                "terminal-setup",
                "Make Shift+Enter add a line",
                "keyboard newline",
            ),
            more("help", "Keys and commands", "shortcuts manual"),
            more("quit", "Quit Connor", "exit close leave"),
        ],
    ),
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
    /// ↓ went past the short list: every command shows.
    pub expanded: bool,
}

pub struct MenuHelpers;

impl MenuHelpers {
    /// The rows; the id of each item is its command line without the `/`.
    pub fn rows(input: &MenuInput<'_>) -> Vec<SheetRow> {
        let query = input.query.trim().to_lowercase();
        if !query.is_empty() {
            return Self::search(input, &query);
        }
        let shown = |entry: &MenuEntry| entry.top && (input.thread || !Self::needs_thread(entry));
        let mut rows = Self::sections(input, &shown);
        let hidden = |entry: &MenuEntry| !shown(entry);
        let rest = Self::sections(input, &hidden);
        let custom = Self::custom(input.custom);
        if input.expanded {
            rows.extend(rest);
            if !custom.is_empty() {
                rows.push(SheetRow::Head("Your commands".to_string()));
                rows.extend(custom.into_iter().map(SheetRow::Item));
            }
        } else {
            let count = super::sheet::SheetHelpers::items(&rest).count() + custom.len();
            rows.push(SheetRow::Head(format!(
                "  {count} more: keep typing, or press ↓"
            )));
        }
        rows
    }

    fn sections(input: &MenuInput<'_>, keep: &dyn Fn(&MenuEntry) -> bool) -> Vec<SheetRow> {
        let mut rows = Vec::new();
        for (title, entries) in SECTIONS {
            let mut items = entries.iter().filter(|e| keep(e)).peekable();
            if items.peek().is_some() {
                rows.push(SheetRow::Head((*title).to_string()));
                rows.extend(items.map(|e| SheetRow::Item(Self::item(input, e))));
            }
        }
        rows
    }

    /// Matches, best first: the command's name, then its title, then any of its words.
    fn search(input: &MenuInput<'_>, query: &str) -> Vec<SheetRow> {
        let entries = SECTIONS.iter().flat_map(|(_, entries)| entries.iter());
        let mut found: Vec<(usize, SheetItem)> = entries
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
        let MenuEntry {
            line, title, words, ..
        } = entry;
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

    fn ids(query: &str, thread: bool, expanded: bool) -> Vec<String> {
        let rows = MenuHelpers::rows(&MenuInput {
            query,
            custom: &CustomCommandSet::default(),
            values: &HashMap::new(),
            thread,
            expanded,
        });
        SheetHelpers::items(&rows).map(|i| i.id.clone()).collect()
    }

    #[test]
    fn every_command_of_the_catalog_has_a_menu_entry() {
        let all = ids("", true, true);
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
        assert_eq!(ids("undo", true, false)[0], "rewind");
        assert_eq!(ids("exit", true, false)[0], "quit");
        assert_eq!(ids("go back", true, false), ["rewind"]);
        assert_eq!(ids("mo", true, false)[0], "model");
        assert_eq!(ids("prefix", true, false), ["context"]);
        assert_eq!(ids("delete", true, false)[0], "delete");
        assert!(ids("zzz", true, false).is_empty());
    }

    #[test]
    fn the_short_list_grows_and_leaves_out_what_needs_a_thread() {
        let short = ids("", true, false);
        assert_eq!(&short[..2], ["rewind", "fork"]);
        assert!(short.len() < 14, "{short:?}");
        let all = ids("", true, true);
        assert_eq!(all[..short.len()], short[..]);
        let idle = ids("", false, false);
        assert!(!idle.contains(&"rewind".to_string()) && idle.contains(&"model".to_string()));
        assert_eq!(ids("", false, true).len(), all.len());
    }
}
