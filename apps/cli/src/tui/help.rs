//! Lines of the help overlay, from the shared command catalog.

use connor_backend::commands::{CommandGroup, CommandHelpers, CommandSpec, Surface};

/// Keys that are not commands, as (keys, what they do).
const KEYS: &[(&str, &str)] = &[
    ("Enter", "send, or run a /command"),
    ("Alt+Enter, Ctrl+J", "new line"),
    (
        "/",
        "command popup (↑↓ select, Tab complete, Enter run, Esc close)",
    ),
    ("//text", "send a message that starts with /"),
    ("? (empty input)", "this help"),
    (
        "Enter (during a run)",
        "queue the message; it is sent when the run ends (/queue)",
    ),
    (
        "↑ ↓ (input)",
        "earlier messages of this thread (on the first / last line)",
    ),
    (
        "Ctrl+R",
        "search the history (Ctrl+R older, Enter use, Esc cancel)",
    ),
    ("Ctrl+G", "edit the input in $VISUAL / $EDITOR"),
    (
        "@",
        "file picker (↑↓ select, Tab/Enter insert, Esc close); the file goes with the message; @@ is a literal @",
    ),
    (
        "Ctrl+S",
        "stash the draft; on an empty input, bring the last stash back",
    ),
    (
        "Esc Esc (empty input)",
        "rewind: fork from an earlier reply (/rewind)",
    ),
    ("Ctrl+L", "draw the screen again"),
    ("Ctrl+Z", "suspend to the shell (Unix); `fg` comes back"),
    ("Esc, Ctrl+C", "cancel a run after its current step"),
    ("Tab", "move focus to the next pane"),
    (
        "Shift+Tab",
        "plan mode on/off: the agent reads and proposes (/plan)",
    ),
    (
        "!cmd",
        "run a command (approval and sandbox as for the agent); its output goes with your next message",
    ),
    ("!!text", "send a message that starts with !"),
    ("Ctrl+T", "show or fold the todo list"),
    ("PgUp, PgDn", "scroll the transcript"),
    (
        "n f c d (panes)",
        "new thread, fork, context view, diff view",
    ),
    (
        "o a d",
        "allow once, allow always, deny a permission request",
    ),
    ("Ctrl+Q", "quit"),
];

pub struct HelpView;

impl HelpView {
    /// Every command of `surface`, by group, then the keys.
    pub fn all(surface: Surface) -> Vec<String> {
        let commands: Vec<&CommandSpec> = CommandHelpers::catalog()
            .into_iter()
            .filter(|c| c.surfaces.has(surface))
            .collect();
        let width = commands
            .iter()
            .map(|c| c.usage().chars().count())
            .max()
            .unwrap_or(0);
        let mut lines = vec![
            "Commands (/help <command> for details; read-only ones also run during a run)"
                .to_string(),
        ];
        for group in CommandGroup::ALL {
            let mut in_group = commands.iter().filter(|c| c.group == group).peekable();
            if in_group.peek().is_none() {
                continue;
            }
            lines.push(String::new());
            lines.push(group.label().to_string());
            for spec in in_group {
                lines.push(format!("  {:width$}  {}", spec.usage(), spec.summary));
            }
        }
        lines.push(String::new());
        lines.push("Keys".to_string());
        let width = KEYS
            .iter()
            .map(|(k, _)| k.chars().count())
            .max()
            .unwrap_or(0);
        lines.extend(KEYS.iter().map(|(k, what)| format!("  {k:width$}  {what}")));
        lines
    }

    /// One command: usage, aliases, summary, notes, and whether it runs during a run.
    pub fn one(spec: &CommandSpec) -> Vec<String> {
        let mut lines = vec![spec.usage(), String::new(), spec.summary.to_string()];
        if !spec.details.is_empty() {
            lines.push(spec.details.to_string());
        }
        lines.push(String::new());
        if !spec.aliases.is_empty() {
            let aliases: Vec<String> = spec.aliases.iter().map(|a| format!("/{a}")).collect();
            lines.push(format!("Aliases: {}", aliases.join(", ")));
        }
        lines.push(format!("Group: {}", spec.group.label()));
        lines.push(if spec.read_only {
            "Read-only: also runs during a run.".to_string()
        } else {
            "Changes the thread: waits for a run to end.".to_string()
        });
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_lists_tui_commands_by_group_and_keys() {
        let text = HelpView::all(Surface::Tui).join("\n");
        for want in ["Thread", "/new [goal]", "/quit", "Keys", "//text"] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
        let web = HelpView::all(Surface::Web).join("\n");
        assert!(!web.contains("/quit"));
    }

    #[test]
    fn help_for_one_command_shows_aliases_and_run_rule() {
        let spec = CommandHelpers::find("exit").unwrap();
        let text = HelpView::one(spec).join("\n");
        for want in ["/quit", "Aliases: /exit", "Read-only"] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
    }
}
