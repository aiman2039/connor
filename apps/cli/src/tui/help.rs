//! Lines of the help window: the keys, then the shared command catalog.

use connor_backend::commands::{
    CommandGroup, CommandHelpers, CommandSpec, CustomCommand, CustomCommandSet, Surface,
};

/// Keys by when they work, as (title, [(keys, what they do)]).
const KEYS: &[(&str, &[(&str, &str)])] = &[
    (
        "Keys",
        &[
            ("Enter", "Send, open or confirm"),
            ("Esc", "Close what is open. With nothing open, stop the run"),
            ("Tab", "Next view: Chat, Changes, Threads"),
            (
                "↑ ↓",
                "Move the choice. In an empty message, earlier messages",
            ),
            (
                "PgUp PgDn, wheel",
                "Scroll, even while Connor waits for an answer",
            ),
            ("/", "Everything else, by name or by what it does"),
        ],
    ),
    (
        "While you write",
        &[
            ("@", "Attach a file (@@ writes a plain @)"),
            ("!", "Run a shell command yourself (!! writes a plain !)"),
            ("//", "Start a message with /"),
            ("Shift+Enter", "New line. Alt+Enter and Ctrl+J do it too"),
            ("Ctrl+R", "Search earlier messages"),
            ("Ctrl+G", "Write in your editor"),
            ("Ctrl+S", "Put the draft aside. Empty, bring it back"),
        ],
    ),
    (
        "Anywhere",
        &[
            ("Shift+Tab", "Plan first, without editing. Again to edit"),
            ("Ctrl+O", "Show steps in short, each, or in full"),
            ("Esc Esc", "Go back to an earlier reply"),
            ("Ctrl+C", "Clear the message, stop the run, or twice: quit"),
            ("Ctrl+Q", "Quit"),
            ("Ctrl+L", "Draw the screen again"),
            ("Ctrl+Z", "Back to the shell; fg returns"),
        ],
    ),
];

pub struct HelpView;

impl HelpView {
    /// The keys, every command of `surface` by group, and the custom commands of the scope.
    pub fn all(surface: Surface, custom: &CustomCommandSet) -> Vec<String> {
        let mut lines = Vec::new();
        for (title, keys) in KEYS {
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push((*title).to_string());
            lines.extend(keys.iter().map(|(key, what)| format!("  {key:<12} {what}")));
        }
        lines.push(String::new());
        lines.push("Commands. /help <command> tells more about one".to_string());
        let commands: Vec<&CommandSpec> = CommandHelpers::catalog()
            .into_iter()
            .filter(|c| c.surfaces.has(surface))
            .collect();
        for group in CommandGroup::ALL {
            let mut in_group = commands.iter().filter(|c| c.group == group).peekable();
            if in_group.peek().is_none() {
                continue;
            }
            lines.push(String::new());
            lines.push(group.label().to_string());
            for spec in in_group {
                lines.push(format!(
                    "  {:<16} {}",
                    format!("/{}", spec.name),
                    spec.summary
                ));
            }
        }
        lines.extend(Self::custom_lines(custom));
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
            for cmd in &custom.commands {
                lines.push(format!("  {:<16} {}", cmd.usage(), cmd.summary()));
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
        for want in ["Thread", "/new", "/quit", "Keys", "Ctrl+O"] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
        assert!(text.contains("Custom: none"), "{text}");
        assert!(text.contains("/init "), "{text}");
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
