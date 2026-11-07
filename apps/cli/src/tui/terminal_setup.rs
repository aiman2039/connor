//! `/terminal-setup`: make Shift+Enter add a new line.
//!
//! The input reads Alt+Enter (Esc then Enter) and Ctrl+J as a new line, and Shift+Enter
//! when the terminal reports it (keyboard protocol). The setup maps Shift+Enter to send
//! Esc+Enter (`\x1b\r`), so it works in every terminal that can map keys. Kitty, Alacritty
//! and Ghostty have plain-text config files: the line can be added there (after a confirm,
//! with a backup first). For the others the view prints what to change.

use std::path::{Path, PathBuf};

/// Reads one environment variable; `None` when unset.
pub type EnvVar<'a> = &'a dyn Fn(&str) -> Option<String>;

/// A comment written above the added lines; also how a second run sees them.
const MARKER: &str = "connor /terminal-setup";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalKind {
    ITerm2,
    AppleTerminal,
    WezTerm,
    Kitty,
    Alacritty,
    Ghostty,
    VsCode,
    /// `TERM_PROGRAM` or `TERM`, when set.
    Unknown(Option<String>),
}

impl TerminalKind {
    pub fn label(&self) -> String {
        match self {
            Self::ITerm2 => "iTerm2".to_string(),
            Self::AppleTerminal => "Apple Terminal".to_string(),
            Self::WezTerm => "WezTerm".to_string(),
            Self::Kitty => "Kitty".to_string(),
            Self::Alacritty => "Alacritty".to_string(),
            Self::Ghostty => "Ghostty".to_string(),
            Self::VsCode => "the VS Code terminal".to_string(),
            Self::Unknown(Some(name)) => format!("an unknown terminal ({name})"),
            Self::Unknown(None) => "an unknown terminal".to_string(),
        }
    }
}

/// Lines to add to a config file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigWrite {
    pub path: PathBuf,
    pub snippet: String,
    /// Set when the file already maps Shift+Enter (by this setup or by hand): nothing to add.
    pub already: Option<String>,
}

/// What `/terminal-setup` shows, and the file it may change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupPlan {
    pub kind: TerminalKind,
    pub lines: Vec<String>,
    pub write: Option<ConfigWrite>,
}

/// What [`TerminalSetupHelpers::apply`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    pub path: PathBuf,
    /// The copy of the old file; `None` when the file was new.
    pub backup: Option<PathBuf>,
}

pub struct TerminalSetupHelpers;

impl TerminalSetupHelpers {
    /// The terminal this process runs in, from its environment.
    pub fn detect(var: EnvVar<'_>) -> TerminalKind {
        let read = |name: &str| var(name).filter(|v| !v.trim().is_empty());
        let program = read("TERM_PROGRAM").unwrap_or_default();
        let term = read("TERM").unwrap_or_default();
        match program.as_str() {
            "vscode" => return TerminalKind::VsCode,
            "iTerm.app" => return TerminalKind::ITerm2,
            "Apple_Terminal" => return TerminalKind::AppleTerminal,
            "WezTerm" => return TerminalKind::WezTerm,
            "ghostty" => return TerminalKind::Ghostty,
            _ => {}
        }
        if read("KITTY_WINDOW_ID").is_some() || term == "xterm-kitty" {
            TerminalKind::Kitty
        } else if read("ALACRITTY_WINDOW_ID").is_some()
            || read("ALACRITTY_SOCKET").is_some()
            || term == "alacritty"
        {
            TerminalKind::Alacritty
        } else if read("GHOSTTY_RESOURCES_DIR").is_some() || term == "xterm-ghostty" {
            TerminalKind::Ghostty
        } else if read("WEZTERM_PANE").is_some() || read("WEZTERM_EXECUTABLE").is_some() {
            TerminalKind::WezTerm
        } else {
            TerminalKind::Unknown(
                Some(program)
                    .filter(|p| !p.is_empty())
                    .or_else(|| Some(term).filter(|t| !t.is_empty())),
            )
        }
    }

    /// The view and the optional config change for `kind`. `home` is the user's home.
    pub fn plan(kind: TerminalKind, home: &Path, var: EnvVar<'_>) -> SetupPlan {
        let config = Self::config_dir(home, var);
        let mut lines = vec![
            format!("Terminal: {}", kind.label()),
            String::new(),
            "Alt+Enter and Ctrl+J always add a new line. This setup makes Shift+Enter send Esc+Enter, which the input reads the same way.".to_string(),
            String::new(),
        ];
        let write = match &kind {
            TerminalKind::Kitty => Some(Self::kitty(&config, var)),
            TerminalKind::Ghostty => Some(Self::ghostty(&config, home)),
            TerminalKind::Alacritty => Self::alacritty(&config, &mut lines),
            TerminalKind::ITerm2 => {
                lines.extend(Self::iterm2());
                None
            }
            TerminalKind::AppleTerminal => {
                lines.extend(Self::apple_terminal());
                None
            }
            TerminalKind::WezTerm => {
                lines.extend(Self::wezterm());
                None
            }
            TerminalKind::VsCode => {
                lines.extend(Self::vscode(home));
                None
            }
            TerminalKind::Unknown(_) => {
                lines.extend(Self::unknown());
                None
            }
        };
        if let Some(write) = &write {
            lines.extend(Self::write_lines(write));
        }
        SetupPlan { kind, lines, write }
    }

    /// Adds the snippet at the end of the file, after copying the file to a backup.
    pub fn apply(write: &ConfigWrite) -> Result<Applied, String> {
        if let Some(reason) = &write.already {
            return Err(format!("{} is not changed: {reason}", write.path.display()));
        }
        let path = &write.path;
        let old = match std::fs::read_to_string(path) {
            Ok(text) => Some(text),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
        }
        let backup = match &old {
            Some(text) => Some(Self::backup(path, text)?),
            None => None,
        };
        let mut text = old.unwrap_or_default();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&write.snippet);
        std::fs::write(path, text)
            .map_err(|err| format!("cannot write {}: {err}", path.display()))?;
        Ok(Applied {
            path: path.clone(),
            backup,
        })
    }

    fn backup(path: &Path, text: &str) -> Result<PathBuf, String> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut n = 0;
        let backup = loop {
            let suffix = if n == 0 {
                String::new()
            } else {
                format!(".{n}")
            };
            let candidate = path.with_file_name(format!("{name}.connor-backup{suffix}"));
            if !candidate.exists() {
                break candidate;
            }
            n += 1;
        };
        std::fs::write(&backup, text)
            .map_err(|err| format!("cannot write the backup {}: {err}", backup.display()))?;
        Ok(backup)
    }

    fn config_dir(home: &Path, var: EnvVar<'_>) -> PathBuf {
        var("XDG_CONFIG_HOME")
            .filter(|v| !v.trim().is_empty())
            .map_or_else(|| home.join(".config"), PathBuf::from)
    }

    fn kitty(config: &Path, var: EnvVar<'_>) -> ConfigWrite {
        let dir = var("KITTY_CONFIG_DIRECTORY")
            .filter(|v| !v.trim().is_empty())
            .map_or_else(|| config.join("kitty"), PathBuf::from);
        let path = dir.join("kitty.conf");
        Self::config_write(
            path,
            "map shift+enter send_text all \\x1b\\r",
            &["map shift+enter"],
        )
    }

    fn ghostty(config: &Path, home: &Path) -> ConfigWrite {
        let xdg = config.join("ghostty/config");
        let mac = home.join("Library/Application Support/com.mitchellh.ghostty/config");
        let path = if !xdg.exists() && mac.exists() {
            mac
        } else {
            xdg
        };
        Self::config_write(
            path,
            "keybind = shift+enter=text:\\x1b\\r",
            &["shift+enter="],
        )
    }

    /// TOML: an appended `[[keyboard.bindings]]` table is valid unless the file already
    /// has `bindings = [...]` under `[keyboard]`; then the view prints the lines instead.
    fn alacritty(config: &Path, lines: &mut Vec<String>) -> Option<ConfigWrite> {
        let snippet =
            "[[keyboard.bindings]]\nkey = \"Return\"\nmods = \"Shift\"\nchars = \"\\u001b\\r\"";
        let path = config.join("alacritty/alacritty.toml");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let inline = text.contains("bindings") && !text.contains("[[keyboard.bindings]]");
        let yaml = config.join("alacritty/alacritty.yml").exists() && !path.exists();
        if inline || yaml {
            lines.push(format!(
                "Add this to {} (in your keyboard bindings):",
                path.display()
            ));
            lines.extend(snippet.lines().map(|l| format!("  {l}")));
            if yaml {
                lines.push(
                    "Your config is alacritty.yml: run `alacritty migrate` first (Alacritty 0.13+ reads TOML).".to_string(),
                );
            }
            return None;
        }
        Some(Self::config_write(path, snippet, &[]))
    }

    fn config_write(path: PathBuf, snippet: &str, existing: &[&str]) -> ConfigWrite {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let already = if text.contains(MARKER) {
            Some("it already has the lines from /terminal-setup".to_string())
        } else {
            existing
                .iter()
                .find(|needle| text.contains(**needle))
                .map(|needle| format!("it already maps Shift+Enter (`{needle}`)"))
        };
        ConfigWrite {
            path,
            snippet: format!(
                "# Added by {MARKER}: Shift+Enter sends Esc+Enter (a new line in connor tui).\n{snippet}\n"
            ),
            already,
        }
    }

    fn write_lines(write: &ConfigWrite) -> Vec<String> {
        let mut lines = vec![format!("Config file: {}", write.path.display())];
        if let Some(reason) = &write.already {
            lines.push(format!("Nothing to add: {reason}."));
            lines.push("If Shift+Enter still sends the message, restart the terminal.".to_string());
            return lines;
        }
        lines.push("Lines to add at the end:".to_string());
        lines.extend(write.snippet.lines().map(|l| format!("  {l}")));
        lines.push(String::new());
        lines.push(format!(
            "Enter adds them (the file is copied to {} first) · q/Esc closes without a change",
            Self::backup_hint(&write.path)
        ));
        lines.push("Then restart the terminal or reload its config.".to_string());
        lines
    }

    fn backup_hint(path: &Path) -> String {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        format!("{name}.connor-backup")
    }

    fn iterm2() -> Vec<String> {
        vec![
            "iTerm2 keeps its settings in a binary plist, so Connor does not edit it. In Settings → Profiles → Keys:".to_string(),
            "  Option 1: General → turn on “Report keys using CSI u” (Connor reads Shift+Enter directly).".to_string(),
            "  Option 2: Key Mappings → + → Keyboard Shortcut Shift+Return, Action “Send Text with ‘vim’ Special Chars”, text \\e\\r.".to_string(),
            "For Alt+Enter: General → Left Option key → Esc+.".to_string(),
        ]
    }

    fn apple_terminal() -> Vec<String> {
        vec![
            "Apple Terminal cannot map Shift+Enter. Use Option+Enter instead:".to_string(),
            "  Settings → Profiles → Keyboard → turn on “Use Option as Meta key”.".to_string(),
            "Ctrl+J also adds a new line without any setting.".to_string(),
        ]
    }

    fn wezterm() -> Vec<String> {
        vec![
            "Connor does not edit Lua config. Add this to the `keys` list in ~/.wezterm.lua (or ~/.config/wezterm/wezterm.lua):".to_string(),
            "  { key = 'Enter', mods = 'SHIFT', action = wezterm.action.SendString '\\x1b\\r' },".to_string(),
            "Or set `config.enable_kitty_keyboard = true`: Connor then reads Shift+Enter directly.".to_string(),
        ]
    }

    fn vscode(home: &Path) -> Vec<String> {
        let mac = home.join("Library/Application Support/Code/User/keybindings.json");
        let path = if mac.parent().is_some_and(Path::exists) {
            mac
        } else {
            home.join(".config/Code/User/keybindings.json")
        };
        vec![
            format!(
                "Run “Preferences: Open Keyboard Shortcuts (JSON)” ({}) and add to the list:",
                path.display()
            ),
            "  {".to_string(),
            "    \"key\": \"shift+enter\",".to_string(),
            "    \"command\": \"workbench.action.terminal.sendSequence\",".to_string(),
            "    \"args\": { \"text\": \"\\u001b\\r\" },".to_string(),
            "    \"when\": \"terminalFocus\"".to_string(),
            "  }".to_string(),
            "Connor does not edit this file (comments and other bindings make it unsafe to rewrite).".to_string(),
        ]
    }

    fn unknown() -> Vec<String> {
        vec![
            "Connor does not know this terminal's config. If it can map keys, map Shift+Enter to send the text Esc+Enter (\\x1b\\r).".to_string(),
            "Known terminals: iTerm2, Apple Terminal, WezTerm, Kitty, Alacritty, Ghostty, VS Code.".to_string(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        let pairs = pairs.to_vec();
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_string())
        }
    }

    fn home() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-terminal-setup-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn terminals_are_detected_from_the_environment() {
        let detect =
            |pairs: &[(&'static str, &'static str)]| TerminalSetupHelpers::detect(&vars(pairs));
        assert_eq!(
            detect(&[("TERM_PROGRAM", "iTerm.app")]),
            TerminalKind::ITerm2
        );
        assert_eq!(
            detect(&[("TERM_PROGRAM", "Apple_Terminal")]),
            TerminalKind::AppleTerminal
        );
        assert_eq!(
            detect(&[("TERM_PROGRAM", "WezTerm")]),
            TerminalKind::WezTerm
        );
        assert_eq!(detect(&[("WEZTERM_PANE", "0")]), TerminalKind::WezTerm);
        assert_eq!(detect(&[("TERM", "xterm-kitty")]), TerminalKind::Kitty);
        assert_eq!(detect(&[("KITTY_WINDOW_ID", "1")]), TerminalKind::Kitty);
        assert_eq!(
            detect(&[("ALACRITTY_WINDOW_ID", "1")]),
            TerminalKind::Alacritty
        );
        assert_eq!(
            detect(&[("TERM_PROGRAM", "ghostty")]),
            TerminalKind::Ghostty
        );
        assert_eq!(detect(&[("TERM", "xterm-ghostty")]), TerminalKind::Ghostty);
        // VS Code's terminal wins over variables inherited from the outer terminal.
        assert_eq!(
            detect(&[("TERM_PROGRAM", "vscode"), ("KITTY_WINDOW_ID", "1")]),
            TerminalKind::VsCode
        );
        assert_eq!(
            detect(&[("TERM", "xterm-256color")]),
            TerminalKind::Unknown(Some("xterm-256color".to_string()))
        );
        assert_eq!(detect(&[]), TerminalKind::Unknown(None));
    }

    #[test]
    fn kitty_config_gets_the_line_once_with_a_backup() {
        let home = home();
        let conf = home.join(".config/kitty/kitty.conf");
        std::fs::create_dir_all(conf.parent().unwrap()).unwrap();
        std::fs::write(&conf, "font_size 13").unwrap();
        let none = vars(&[]);
        let plan = TerminalSetupHelpers::plan(TerminalKind::Kitty, &home, &none);
        let write = plan.write.clone().unwrap();
        assert_eq!(write.path, conf);
        assert!(write.already.is_none());
        assert!(plan.lines.iter().any(|l| l.contains("Enter adds them")));
        let applied = TerminalSetupHelpers::apply(&write).unwrap();
        let backup = applied.backup.unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "font_size 13");
        let text = std::fs::read_to_string(&conf).unwrap();
        assert!(text.starts_with("font_size 13\n\n# Added by connor /terminal-setup"));
        assert!(text.contains("map shift+enter send_text all \\x1b\\r\n"));
        // A second run sees its own lines and changes nothing.
        let again = TerminalSetupHelpers::plan(TerminalKind::Kitty, &home, &none);
        let write = again.write.unwrap();
        assert!(write.already.is_some());
        assert!(TerminalSetupHelpers::apply(&write).is_err());
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), text);
    }

    #[test]
    fn ghostty_and_alacritty_new_files_and_existing_mappings() {
        let home = home();
        let xdg = home.join("xdg");
        let env = |name: &str| (name == "XDG_CONFIG_HOME").then(|| xdg.display().to_string());
        let plan = TerminalSetupHelpers::plan(TerminalKind::Ghostty, &home, &env);
        let write = plan.write.unwrap();
        assert_eq!(write.path, xdg.join("ghostty/config"));
        let applied = TerminalSetupHelpers::apply(&write).unwrap();
        assert_eq!(applied.backup, None, "a new file has nothing to back up");
        assert!(
            std::fs::read_to_string(&write.path)
                .unwrap()
                .contains("keybind = shift+enter=text:\\x1b\\r")
        );

        let toml = xdg.join("alacritty/alacritty.toml");
        std::fs::create_dir_all(toml.parent().unwrap()).unwrap();
        std::fs::write(&toml, "[keyboard]\nbindings = []\n").unwrap();
        let mut lines = Vec::new();
        let plan = TerminalSetupHelpers::plan(TerminalKind::Alacritty, &home, &env);
        assert!(
            plan.write.is_none(),
            "an inline bindings list is not edited"
        );
        lines.extend(plan.lines);
        assert!(lines.iter().any(|l| l.contains("[[keyboard.bindings]]")));
        std::fs::write(&toml, "[font]\nsize = 12\n").unwrap();
        let plan = TerminalSetupHelpers::plan(TerminalKind::Alacritty, &home, &env);
        TerminalSetupHelpers::apply(&plan.write.unwrap()).unwrap();
        let text = std::fs::read_to_string(&toml).unwrap();
        assert!(text.contains("[[keyboard.bindings]]\nkey = \"Return\"\nmods = \"Shift\""));
        assert!(toml.with_file_name("alacritty.toml.connor-backup").exists());

        let kitty = home.join(".config/kitty/kitty.conf");
        std::fs::create_dir_all(kitty.parent().unwrap()).unwrap();
        std::fs::write(&kitty, "map shift+enter send_text all \\n\n").unwrap();
        let none = vars(&[]);
        let plan = TerminalSetupHelpers::plan(TerminalKind::Kitty, &home, &none);
        assert!(
            plan.write
                .unwrap()
                .already
                .unwrap()
                .contains("already maps")
        );
    }

    #[test]
    fn other_terminals_get_instructions_only() {
        let home = home();
        let none = vars(&[]);
        for (kind, needle) in [
            (TerminalKind::ITerm2, "CSI u"),
            (TerminalKind::AppleTerminal, "Use Option as Meta key"),
            (TerminalKind::WezTerm, "SendString"),
            (
                TerminalKind::VsCode,
                "workbench.action.terminal.sendSequence",
            ),
            (TerminalKind::Unknown(None), "Esc+Enter"),
        ] {
            let plan = TerminalSetupHelpers::plan(kind, &home, &none);
            assert!(plan.write.is_none());
            assert!(
                plan.lines.iter().any(|l| l.contains(needle)),
                "{:?}",
                plan.lines
            );
        }
    }
}
