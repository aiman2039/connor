//! Command rules and the user's permissions file (#848).
//!
//! A rule is `{ "match": "git push", "action": "allow" | "ask" | "deny" }`: `match` is an
//! argv prefix, written as words (quote a word that has spaces). The first rule that
//! matches decides. The order for a command is: plan mode refuses, then a rule, then the
//! fixed allowlist, then the `permissions` default.
//!
//! The rules and the mode the TUI sets are in `~/.connor/permissions.jsonc`, a file of
//! the user, never of the repo: a cloned repo cannot give itself a rule. Connor reads the
//! file again at each decision, so a change applies to the next command.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::permissions::{PERMISSIONS_ENV, PermissionMode};
use crate::config::{LayeredSettings, SettingsLayer};
use crate::scope::AtomicFile;

/// The user's permissions file, below the home folder.
pub const PERMISSIONS_FILE: &str = ".connor/permissions.jsonc";

/// What a matching rule does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleAction {
    /// Run without asking.
    Allow,
    /// Stop and ask, also in `permissions: auto` and for an allowlisted command.
    Ask,
    /// Refuse without asking; the model gets an error that names the rule.
    Deny,
}

/// One command rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRule {
    /// The argv prefix as words, such as `git push`.
    #[serde(rename = "match")]
    pub prefix: String,
    pub action: RuleAction,
}

impl CommandRule {
    /// The words of the prefix; `None` when it is empty or its quotes do not close.
    fn words(&self) -> Option<Vec<String>> {
        shlex::split(&self.prefix).filter(|words| !words.is_empty())
    }

    /// `true` when `argv` starts with the prefix.
    fn matches(&self, argv: &[String]) -> bool {
        self.words().is_some_and(|words| {
            argv.len() >= words.len() && words.iter().zip(argv).all(|(a, b)| a == b)
        })
    }
}

/// The rule that decided a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleHit {
    pub action: RuleAction,
    /// The rule's `match`, for messages.
    pub prefix: String,
}

/// What `run_command` does with a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandStep {
    Run,
    Ask,
    /// Refused; the text is the tool result.
    Deny(String),
}

/// The rules in force.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandRules {
    rules: Vec<CommandRule>,
    /// Why the file could not be read. Every command then asks.
    unreadable: Option<String>,
}

impl CommandRules {
    pub fn new(rules: Vec<CommandRule>) -> Self {
        Self {
            rules,
            unreadable: None,
        }
    }

    /// The rules of the user's file. None in a process without loaded settings (tests).
    pub fn current() -> Self {
        let Some(store) = PermissionStore::user() else {
            return Self::default();
        };
        match store.load() {
            Ok(file) => Self::new(file.rules),
            Err(err) => {
                tracing::warn!("permissions: {err}; every command asks");
                Self {
                    rules: Vec::new(),
                    unreadable: Some(err),
                }
            }
        }
    }

    /// The first rule that matches `argv`. An unreadable file asks.
    pub fn decide(&self, argv: &[String]) -> Option<RuleHit> {
        if let Some(err) = &self.unreadable {
            return Some(RuleHit {
                action: RuleAction::Ask,
                prefix: format!("({err})"),
            });
        }
        self.rules
            .iter()
            .find(|rule| rule.matches(argv))
            .map(|rule| RuleHit {
                action: rule.action,
                prefix: rule.prefix.clone(),
            })
            .or_else(|| Self::install(argv))
            .or_else(|| self.restrict(&Self::shell_script(argv)?))
    }

    /// The script of `sh -c <script>`. An agent may send its words apart.
    fn shell_script(argv: &[String]) -> Option<String> {
        let [shell, flag, script @ ..] = argv else {
            return None;
        };
        let name = shell.rsplit('/').next()?;
        let runs = ["sh", "bash", "zsh", "dash"].contains(&name)
            && flag.starts_with('-')
            && flag.ends_with('c');
        (runs && !script.is_empty()).then(|| script.join(" "))
    }

    /// The strictest `deny` or `ask` rule for any command in a shell line. An `allow` rule
    /// never counts: it says nothing about the rest of the line.
    fn restrict(&self, line: &str) -> Option<RuleHit> {
        let mut asks = None;
        for command in ShellLine::commands(line) {
            let start = command
                .iter()
                .position(|word| {
                    !Self::is_assignment(word) && !SHELL_KEYWORDS.contains(&word.as_str())
                })
                .unwrap_or(command.len());
            let argv = command.get(start..).unwrap_or_default();
            let hit = match self.decide(argv) {
                Some(hit) if hit.action == RuleAction::Allow => Self::install(argv),
                hit => hit,
            };
            match hit {
                Some(hit) if hit.action == RuleAction::Deny => return Some(hit),
                hit => asks = asks.or(hit),
            }
        }
        asks
    }

    /// The built-in rule: a package install asks, also in `permissions: auto`, because it
    /// downloads and runs code from the network. A user rule for the same command comes
    /// first, so `allow npm install` turns it off for that command.
    fn install(argv: &[String]) -> Option<RuleHit> {
        INSTALL_COMMANDS
            .iter()
            .find(|words| argv.len() >= words.len() && words.iter().zip(argv).all(|(a, b)| *a == b))
            .map(|words| RuleHit {
                action: RuleAction::Ask,
                prefix: format!("{} (built-in: package installs ask)", words.join(" ")),
            })
    }

    /// `NAME=value` before a command.
    fn is_assignment(word: &str) -> bool {
        word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    }

    /// The built-in rules as the UIs list them: `npm install`, `pip install`, ...
    pub fn builtin_ask() -> Vec<String> {
        INSTALL_COMMANDS
            .iter()
            .map(|words| words.join(" "))
            .collect()
    }

    /// [`Self::decide`] for a CLI agent's shell line. In a line with a shell operator,
    /// substitution or redirect, a `deny` or `ask` rule for any of its commands counts; an
    /// `allow` rule does not.
    pub fn decide_line(&self, line: &str) -> Option<RuleHit> {
        if !line.contains(SHELL_CHARS)
            && let Some(hit) = shlex::split(line).and_then(|argv| self.decide(&argv))
        {
            return Some(hit);
        }
        self.restrict(line)
    }

    /// What `run_command` does with `argv`. `check` is `false` when the user already
    /// allowed this call (once or always): only a `deny` rule stops it then.
    /// `allowlisted` says whether the fixed allowlist runs it without asking.
    pub(in crate::agent) fn step(
        &self,
        argv: &[String],
        check: bool,
        allowlisted: impl FnOnce() -> bool,
    ) -> CommandStep {
        let hit = self.decide(argv);
        match hit {
            Some(RuleHit {
                action: RuleAction::Deny,
                prefix,
            }) => CommandStep::Deny(Self::denial(&prefix)),
            _ if !check => CommandStep::Run,
            Some(RuleHit {
                action: RuleAction::Allow,
                ..
            }) => CommandStep::Run,
            Some(_) => CommandStep::Ask,
            None if allowlisted() => CommandStep::Run,
            None => CommandStep::Ask,
        }
    }

    /// The tool result of a command a `deny` rule refused.
    pub fn denial(prefix: &str) -> String {
        format!(
            "denied by the user's permission rule `{prefix}` (Settings > Permissions, ~/{PERMISSIONS_FILE}): do not run it again; if the task needs it, tell the user"
        )
    }
}

/// Commands that install packages: they ask, also in `permissions: auto`, unless a user
/// rule for the command says otherwise.
const INSTALL_COMMANDS: &[&[&str]] = &[
    &["npm", "install"],
    &["npm", "i"],
    &["npm", "ci"],
    &["npm", "add"],
    &["pnpm", "install"],
    &["pnpm", "i"],
    &["pnpm", "add"],
    &["yarn", "install"],
    &["yarn", "add"],
    &["bun", "install"],
    &["bun", "add"],
    &["pip", "install"],
    &["pip3", "install"],
    &["uv", "add"],
    &["uv", "pip", "install"],
    &["cargo", "install"],
    &["go", "install"],
    &["gem", "install"],
    &["brew", "install"],
    &["apt", "install"],
    &["apt-get", "install"],
];

/// Characters that make a shell line more than one plain command.
const SHELL_CHARS: &[char] = &[';', '|', '&', '<', '>', '$', '`', '(', ')', '{', '}', '\n'];

/// Words that can stand before a command.
const SHELL_KEYWORDS: &[&str] = &[
    "if", "then", "elif", "else", "while", "until", "do", "!", "time",
];

/// Splits a shell line into its commands. Not a full shell parser: what it cannot read is
/// split at every operator, so a rule matches too often rather than too rarely.
struct ShellLine;

impl ShellLine {
    /// The words of each command, also of those in `$(…)` and backticks.
    fn commands(line: &str) -> Vec<Vec<String>> {
        let mut parts = Vec::new();
        // Where a scan starts: the line, and each substitution inside double quotes.
        let mut starts = vec![0];
        let mut next = 0;
        while let Some(start) = starts.get(next).copied() {
            next += 1;
            Self::scan(line, start, &mut parts, &mut starts);
        }
        let mut commands = Vec::new();
        for part in parts {
            if let Some(words) = shlex::split(part) {
                commands.push(words);
            } else {
                commands.extend(part.split(SHELL_CHARS).map(|piece| {
                    shlex::split(piece)
                        .unwrap_or_else(|| piece.split_whitespace().map(str::to_string).collect())
                }));
            }
        }
        commands.retain(|words| !words.is_empty());
        commands
    }

    fn scan<'a>(line: &'a str, start: usize, parts: &mut Vec<&'a str>, starts: &mut Vec<usize>) {
        let mut from = start;
        let mut quote = None;
        let mut chars = line[start..].char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            let after = start + at + c.len_utf8();
            match (quote, c) {
                (None | Some('"'), '\\') => {
                    chars.next();
                }
                (None, '\'' | '"') => quote = Some(c),
                (Some(open), _) if open == c => quote = None,
                (Some('"'), '`') => Self::add(starts, after),
                (Some('"'), '$') if chars.peek().is_some_and(|(_, c)| *c == '(') => {
                    Self::add(starts, after + 1);
                }
                // `$NAME` is a word; `$(` splits at the bracket.
                (None, c) if c != '$' && SHELL_CHARS.contains(&c) => {
                    parts.push(&line[from..start + at]);
                    from = after;
                }
                _ => {}
            }
        }
        parts.push(&line[from..]);
    }

    fn add(starts: &mut Vec<usize>, at: usize) {
        if !starts.contains(&at) {
            starts.push(at);
        }
    }
}

/// What the permissions file holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionFile {
    /// `auto` or `ask`; unset = the `permissions` setting decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default)]
    pub rules: Vec<CommandRule>,
}

/// The user's permissions file.
#[derive(Clone, Debug)]
pub struct PermissionStore {
    path: PathBuf,
}

impl PermissionStore {
    /// The file below `home`.
    pub fn new(home: &Path) -> Self {
        Self {
            path: home.join(PERMISSIONS_FILE),
        }
    }

    /// The file of this process's user; `None` before the settings are loaded (tests) or
    /// without a home folder.
    pub fn user() -> Option<Self> {
        LayeredSettings::global()?.home().map(Self::new)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file; a missing file is empty.
    pub fn load(&self) -> Result<PermissionFile, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(PermissionFile::default());
            }
            Err(err) => return Err(format!("cannot read {}: {err}", self.path.display())),
        };
        let value = jsonc_parser::parse_to_serde_value(&text, &Default::default())
            .map_err(|err| format!("{} is not valid JSONC: {err}", self.path.display()))?
            .unwrap_or(serde_json::Value::Object(serde_json::Map::new()));
        serde_json::from_value(value)
            .map_err(|err| format!("{} is not a permissions file: {err}", self.path.display()))
    }

    /// Checks `file` and writes it whole (comments in the file are not kept).
    pub fn save(&self, file: &PermissionFile) -> Result<(), String> {
        Self::validate(file)?;
        let body = serde_json::to_string_pretty(file).map_err(|err| err.to_string())?;
        let text = format!(
            "// Connor permissions (#848): written by Settings > Permissions. First matching rule wins.\n{body}\n"
        );
        AtomicFile::write(&self.path, text.as_bytes())
            .map_err(|err| format!("cannot write {}: {err}", self.path.display()))
    }

    /// A mode other than `auto`/`ask`, or a rule without words, is refused.
    fn validate(file: &PermissionFile) -> Result<(), String> {
        if let Some(mode) = &file.mode
            && !matches!(mode.as_str(), "auto" | "ask")
        {
            return Err(format!("mode `{mode}` is not `auto` or `ask`"));
        }
        if let Some(rule) = file.rules.iter().find(|rule| rule.words().is_none()) {
            return Err(format!(
                "rule `{}` has no command words (or a quote does not close)",
                rule.prefix
            ));
        }
        Ok(())
    }
}

/// Where the mode comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeSource {
    /// `~/.connor/settings.managed.jsonc`: locked.
    Managed,
    /// The `CONNOR_PERMISSIONS` variable.
    Env,
    /// `~/.connor/permissions.jsonc`, the file the TUI writes.
    File,
    /// `permissions` in `~/.connor/settings.jsonc`.
    Settings,
    /// Nothing sets it: `auto`.
    Default,
}

/// The mode, where it comes from, and the source text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModeSetting {
    pub mode: PermissionMode,
    pub source: ModeSource,
    /// The file or variable.
    pub detail: String,
}

impl ModeSetting {
    /// Highest first: the managed file, the variable, the permissions file, the user
    /// settings file, the default. The repo files never count (`user_only`).
    pub fn resolve() -> Self {
        let env = |name: &str| std::env::var(name).ok();
        let settings = LayeredSettings::global();
        let resolved = settings
            .zip(LayeredSettings::key_of_env(PERMISSIONS_ENV))
            .map(|(settings, key)| settings.resolve(key, &env));
        // Without loaded settings (tests): the variable alone.
        let (value, layer, detail) = resolved.map_or_else(
            || {
                let value = env(PERMISSIONS_ENV).filter(|v| !v.trim().is_empty());
                let layer = if value.is_some() {
                    SettingsLayer::Env
                } else {
                    SettingsLayer::Default
                };
                (value, layer, PERMISSIONS_ENV.to_string())
            },
            |r| (r.value, r.origin.layer, r.origin.source),
        );
        let file = || {
            let store = PermissionStore::user()?;
            let mode = store.load().ok()?.mode?;
            Some((mode, store.path().display().to_string()))
        };
        let (value, source, detail) = match layer {
            SettingsLayer::Managed => (value, ModeSource::Managed, detail),
            SettingsLayer::Env => (value, ModeSource::Env, detail),
            _ => match file() {
                Some((mode, path)) => (Some(mode), ModeSource::File, path),
                None if layer == SettingsLayer::User => (value, ModeSource::Settings, detail),
                None => (value, ModeSource::Default, "built-in".to_string()),
            },
        };
        Self {
            mode: PermissionMode::of(value.as_deref()),
            source,
            detail,
        }
    }

    /// Why a mode saved in the permissions file does not apply: a higher source sets it.
    pub fn overridden(&self) -> Option<String> {
        match self.source {
            ModeSource::Managed => Some(format!("locked by managed settings ({})", self.detail)),
            ModeSource::Env => Some(format!(
                "set by the variable {PERMISSIONS_ENV} for this server"
            )),
            _ => None,
        }
    }
}

/// The permission mode and command rules in force.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsView {
    /// `auto` or `ask`: the mode in force.
    pub mode: String,
    pub mode_source: ModeSource,
    /// The file or variable the mode comes from.
    pub mode_detail: String,
    /// Why a change to the mode here does not apply; `null` = it applies.
    pub mode_overridden: Option<String>,
    pub rules: Vec<CommandRule>,
    /// Built-in rules: commands that ask whatever the default is (package installs),
    /// unless one of `rules` matches first.
    pub builtin_ask: Vec<String>,
    /// The permissions file.
    pub file: String,
    /// Why the file could not be read (every command asks until it is fixed).
    pub error: Option<String>,
}

impl PermissionsView {
    /// The view of `store` (the mode comes from [`ModeSetting::resolve`]).
    pub fn of(store: &PermissionStore) -> Self {
        let setting = ModeSetting::resolve();
        let (rules, error) = match store.load() {
            Ok(file) => (file.rules, None),
            Err(err) => (Vec::new(), Some(err)),
        };
        Self {
            mode: setting.mode.name().to_string(),
            mode_source: setting.source,
            mode_detail: setting.detail.clone(),
            mode_overridden: setting.overridden(),
            rules,
            builtin_ask: CommandRules::builtin_ask(),
            file: store.path().display().to_string(),
            error,
        }
    }

    /// `/permissions` in the TUI: the mode and the rules, one line each.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!(
            "mode: {} ({}: {})",
            self.mode,
            match self.mode_source {
                ModeSource::Managed => "managed",
                ModeSource::Env => "variable",
                ModeSource::File => "permissions file",
                ModeSource::Settings => "user settings",
                ModeSource::Default => "default",
            },
            self.mode_detail
        )];
        if let Some(why) = &self.mode_overridden {
            out.push(format!("  {why}"));
        }
        if let Some(err) = &self.error {
            out.push(format!("error: {err}; every command asks"));
        }
        if self.rules.is_empty() {
            out.push("rules: none".to_string());
        } else {
            out.push("rules (first match wins):".to_string());
            for (n, rule) in self.rules.iter().enumerate() {
                let action = match rule.action {
                    RuleAction::Allow => "allow",
                    RuleAction::Ask => "ask",
                    RuleAction::Deny => "deny",
                };
                out.push(format!("  {}. {action:<5} {}", n + 1, rule.prefix));
            }
        }
        out.push(format!(
            "built-in: package installs ask ({}); an allow rule for the command turns that off",
            self.builtin_ask.join(", ")
        ));
        out.push(format!("file: {}", self.file));
        out.push(
            "Always asked or refused: plan mode, API snapshots, the turn-end gate.".to_string(),
        );
        out.push("Edit `~/.connor/permissions.jsonc` to change them.".to_string());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(prefix: &str, action: RuleAction) -> CommandRule {
        CommandRule {
            prefix: prefix.to_string(),
            action,
        }
    }

    fn argv(line: &str) -> Vec<String> {
        shlex::split(line).unwrap()
    }

    fn rules() -> CommandRules {
        CommandRules::new(vec![
            rule("git push --force", RuleAction::Deny),
            rule("git push", RuleAction::Ask),
            rule("git", RuleAction::Allow),
            rule("cargo test", RuleAction::Deny),
            rule("npm 'run lint'", RuleAction::Allow),
        ])
    }

    #[test]
    fn a_package_install_asks_unless_a_user_rule_matches_first() {
        let none = CommandRules::default();
        let action = |rules: &CommandRules, line: &str| rules.decide(&argv(line)).map(|h| h.action);
        for line in [
            "npm install",
            "pnpm add left-pad",
            "pip install x",
            "cargo install ripgrep",
        ] {
            assert_eq!(action(&none, line), Some(RuleAction::Ask), "{line}");
        }
        for line in ["npm test", "cargo build", "pip list", "installer --help"] {
            assert_eq!(action(&none, line), None, "{line}");
        }
        let hit = none.decide(&argv("npm install")).unwrap();
        assert!(hit.prefix.contains("built-in"), "{}", hit.prefix);
        // The user's rule comes first.
        let allowed = CommandRules::new(vec![rule("npm install", RuleAction::Allow)]);
        assert_eq!(action(&allowed, "npm install"), Some(RuleAction::Allow));
        assert_eq!(action(&allowed, "pnpm install"), Some(RuleAction::Ask));
        // A shell line: an install in any part asks; other compound lines match nothing.
        let line = |text: &str| none.decide_line(text).map(|h| h.action);
        assert_eq!(
            line("cd apps/frontend && pnpm install"),
            Some(RuleAction::Ask)
        );
        assert_eq!(
            line("CI=1 npm ci --silent | tail -3"),
            Some(RuleAction::Ask)
        );
        assert_eq!(line("cd apps && ls | head"), None);
        assert_eq!(line("pnpm install"), Some(RuleAction::Ask));
        assert!(CommandRules::builtin_ask().contains(&"npm install".to_string()));
    }

    #[test]
    fn the_first_rule_whose_prefix_matches_decides() {
        let rules = rules();
        let action = |line: &str| rules.decide(&argv(line)).map(|hit| hit.action);
        assert_eq!(action("git push --force origin"), Some(RuleAction::Deny));
        assert_eq!(action("git push origin main"), Some(RuleAction::Ask));
        assert_eq!(action("git fetch"), Some(RuleAction::Allow));
        assert_eq!(action("gitk"), None, "a prefix matches whole words");
        assert_eq!(action("npm 'run lint' --fix"), Some(RuleAction::Allow));
        assert_eq!(action("npm run lint"), None, "a quoted word is one word");
        assert_eq!(action("ls"), None);
    }

    #[test]
    fn a_rule_comes_before_the_allowlist_and_the_allowlist_before_the_default() {
        let rules = rules();
        let step =
            |line: &str, check: bool, listed: bool| rules.step(&argv(line), check, || listed);
        // `cargo test` is on the allowlist; the deny rule still refuses it.
        let CommandStep::Deny(text) = step("cargo test -p x", true, true) else {
            panic!("a deny rule refuses");
        };
        assert!(text.contains("`cargo test`"), "{text}");
        // A deny rule also stops a call the user allowed before.
        assert!(matches!(
            step("cargo test", false, true),
            CommandStep::Deny(_)
        ));
        assert_eq!(
            step("git push", true, true),
            CommandStep::Ask,
            "ask beats the allowlist"
        );
        assert_eq!(
            step("git push", false, false),
            CommandStep::Run,
            "an approval runs it"
        );
        assert_eq!(
            step("git stash", true, false),
            CommandStep::Run,
            "allow runs"
        );
        assert_eq!(step("ls", true, true), CommandStep::Run, "allowlisted");
        assert_eq!(
            step("make", true, false),
            CommandStep::Ask,
            "the default decides"
        );
    }

    #[test]
    fn a_shell_line_is_held_to_the_deny_and_ask_rules_of_each_command() {
        let rules = rules();
        let action = |line: &str| rules.decide_line(line).map(|hit| hit.action);
        assert_eq!(action("git push origin"), Some(RuleAction::Ask));
        for line in [
            "cargo test && rm -rf x",
            "cd x && cargo test",
            "cargo test $(x)",
            "CI=$X cargo test",
            "CI=1 cargo test",
            "echo \"$(cargo test)\"",
            "echo \"`cargo test`\"",
            "if true; then cargo test; fi",
            "cat <<EOF\ndon't\nEOF\ncargo test",
            "cargo test 'a;b' | head",
            "git push; cargo test",
            "bash -lc 'cd x && cargo test'",
        ] {
            assert_eq!(action(line), Some(RuleAction::Deny), "{line}");
        }
        let argv = ["/bin/sh", "-c", "cd x && cargo test"].map(str::to_string);
        assert_eq!(rules.decide(&argv).unwrap().action, RuleAction::Deny);
        assert_eq!(action("cd x && git push"), Some(RuleAction::Ask));
        // An allow rule says nothing about the rest of the line; quoted text is no command.
        for line in [
            "git log | head",
            "git 'unclosed",
            "git commit -m 'x; cargo test'",
            "echo \"cargo test; y\" | cat",
        ] {
            assert_eq!(action(line), None, "{line}");
        }
    }

    #[test]
    fn an_unreadable_file_makes_every_command_ask() {
        let rules = CommandRules {
            rules: vec![rule("ls", RuleAction::Allow)],
            unreadable: Some("broken".to_string()),
        };
        assert_eq!(rules.step(&argv("ls"), true, || true), CommandStep::Ask);
    }

    #[test]
    fn the_store_round_trips_and_refuses_bad_rules_and_modes() {
        let home = crate::scope::TestRepo::new("permission-store");
        let store = PermissionStore::new(&home);
        assert_eq!(
            store.load().unwrap(),
            PermissionFile::default(),
            "no file = empty"
        );
        let file = PermissionFile {
            mode: Some("ask".to_string()),
            rules: vec![
                rule("git push", RuleAction::Deny),
                rule("npm test", RuleAction::Allow),
            ],
        };
        store.save(&file).unwrap();
        assert_eq!(store.load().unwrap(), file);
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert!(text.contains("\"match\": \"git push\""), "{text}");
        for bad in [
            PermissionFile {
                mode: Some("yolo".to_string()),
                rules: Vec::new(),
            },
            PermissionFile {
                mode: None,
                rules: vec![rule("  ", RuleAction::Allow)],
            },
            PermissionFile {
                mode: None,
                rules: vec![rule("git 'x", RuleAction::Allow)],
            },
        ] {
            assert!(store.save(&bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            store.load().unwrap(),
            file,
            "a refused save changes nothing"
        );
        std::fs::write(store.path(), "{ \"rules\": 3 }").unwrap();
        assert!(store.load().is_err());
    }

    #[test]
    fn the_tui_lines_name_the_mode_source_and_each_rule() {
        let view = PermissionsView {
            mode: "ask".to_string(),
            mode_source: ModeSource::Env,
            mode_detail: PERMISSIONS_ENV.to_string(),
            mode_overridden: Some("set by the variable".to_string()),
            rules: vec![rule("git push", RuleAction::Deny)],
            builtin_ask: CommandRules::builtin_ask(),
            file: "/h/.connor/permissions.jsonc".to_string(),
            error: None,
        };
        let text = view.lines().join("\n");
        assert!(
            text.contains("mode: ask (variable: CONNOR_PERMISSIONS)"),
            "{text}"
        );
        assert!(text.contains("1. deny  git push"), "{text}");
        assert!(text.contains("/h/.connor/permissions.jsonc"), "{text}");
        assert!(
            text.contains("built-in: package installs ask (npm install"),
            "{text}"
        );
    }
}
