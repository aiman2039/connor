//! Lines of the help overlay, from the shared command catalog.

use connor_backend::commands::{
    CommandGroup, CommandHelpers, CommandSpec, CustomCommand, CustomCommandSet, Surface,
};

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
        "queue the message; it starts when the run ends done (/queue)",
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
    (
        "Esc, Ctrl+C",
        "cancel a run; a running command or model call stops",
    ),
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
    /// Every command of `surface`, by group, the custom commands of the scope, then the keys.
    pub fn all(surface: Surface, custom: &CustomCommandSet) -> Vec<String> {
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
        lines.extend(Self::custom_lines(custom));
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

    /// The "Custom" section: `.connor/commands/*.md` of the scope and skipped files.
    fn custom_lines(custom: &CustomCommandSet) -> Vec<String> {
        let mut lines = vec![String::new()];
        if custom.commands.is_empty() {
            lines.push(
                "Custom: none (add .connor/commands/<name>.md at the root or in a component)"
                    .to_string(),
            );
        } else {
            lines.push("Custom (.connor/commands)".to_string());
            let width = custom
                .commands
                .iter()
                .map(|c| c.usage().chars().count())
                .max()
                .unwrap_or(0);
            for cmd in &custom.commands {
                lines.push(format!("  {:width$}  {}", cmd.usage(), cmd.summary()));
            }
        }
        lines.extend(custom.warnings.iter().map(|w| format!("  ! {w}")));
        lines
    }

    /// One custom command: usage, summary, file, model and scope, and the template.
    pub fn custom(cmd: &CustomCommand) -> Vec<String> {
        let mut lines = vec![cmd.usage(), String::new(), cmd.summary(), String::new()];
        lines.push(format!("Custom command from {}", cmd.source));
        if let Some(model) = &cmd.model {
            lines.push(format!("Model: {model} (the thread switches to it first)"));
        }
        if let Some(scope) = &cmd.scope {
            lines.push(format!(
                "Scope: {scope} (runs in a new thread there when the scope differs)"
            ));
        }
        lines.push(String::new());
        lines.push("Prompt ($ARGUMENTS = all arguments, $1 $2 … = words):".to_string());
        lines.extend(cmd.template.lines().map(|l| format!("  {l}")));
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
        let text = HelpView::all(Surface::Tui, &CustomCommandSet::default()).join("\n");
        for want in ["Thread", "/new [goal]", "/quit", "Keys", "//text"] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
        let web = HelpView::all(Surface::Web, &CustomCommandSet::default()).join("\n");
        assert!(!web.contains("/quit"));
        assert!(text.contains("Custom: none"), "{text}");
        assert!(text.contains("/init [component]"), "{text}");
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
