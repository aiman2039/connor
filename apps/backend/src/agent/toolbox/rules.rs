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

    /// The script of `sh -c <script>`, with any flags around `-c`. An agent may send its
    /// words apart.
    fn shell_script(argv: &[String]) -> Option<String> {
        let (shell, mut rest) = argv.split_first()?;
        if !ShellLine::is_shell(shell) {
            return None;
        }
        let mut runs = false;
        while let Some((flag, tail)) = rest.split_first() {
            if !flag.starts_with(['-', '+']) {
                break;
            }
            rest = tail;
            if flag == "-" || flag == "--" {
                break;
            }
            let values = if flag.starts_with("--") {
                usize::from(["--rcfile", "--init-file"].contains(&flag.as_str()))
            } else {
                runs |= flag.starts_with('-') && flag.contains('c');
                // `-o pipefail`, also in a group such as `-euo pipefail`.
                flag.matches(['o', 'O']).count()
            };
            rest = rest.get(values..).unwrap_or_default();
        }
        (runs && !rest.is_empty()).then(|| rest.join(" "))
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

/// Programs that run the text they get as commands.
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash"];

/// Nested substitutions that are read; a deeper line is split at every operator.
const MAX_SHELL_DEPTH: usize = 32;

/// Splits a shell line into its commands, without comments, redirects and here-documents.
/// Not a full shell parser: a line it cannot read for sure is also split at every operator,
/// so a rule matches too often rather than too rarely.
struct ShellLine {
    chars: Vec<char>,
    at: usize,
    depth: usize,
    found: ShellFound,
}

/// What a scan found.
#[derive(Default)]
struct ShellFound {
    /// The words of each command, also of those in `$(…)` and backticks.
    commands: Vec<Vec<String>>,
    /// Here-documents and here-strings: commands when a shell reads them.
    inputs: Vec<String>,
    /// The line is not read for sure.
    unsure: bool,
}

/// What the next word of a command is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NextWord {
    Argument,
    /// The file or descriptor of a redirect.
    Target,
    /// The text of `<<<`.
    HereString,
    /// The end word of `<<`, or of `<<-`, which ignores leading tabs.
    HereEnd {
        tabs: bool,
    },
}

/// The command that is read now.
struct ShellCommand {
    words: Vec<String>,
    word: Option<String>,
    /// A part of `word` is quoted.
    quoted: bool,
    next: NextWord,
    /// Here-documents that start at the next line.
    here: Vec<HereDocument>,
}

struct HereDocument {
    end: String,
    tabs: bool,
    /// A quoted end word: the text has no substitutions.
    literal: bool,
}

impl ShellCommand {
    fn new() -> Self {
        Self {
            words: Vec::new(),
            word: None,
            quoted: false,
            next: NextWord::Argument,
            here: Vec::new(),
        }
    }

    fn text(&mut self) -> &mut String {
        self.word.get_or_insert_default()
    }

    fn end_word(&mut self, found: &mut ShellFound) {
        let quoted = std::mem::take(&mut self.quoted);
        let Some(word) = self.word.take() else {
            return;
        };
        match std::mem::replace(&mut self.next, NextWord::Argument) {
            NextWord::Argument => self.words.push(word),
            NextWord::Target => {}
            NextWord::HereString => found.inputs.push(word),
            NextWord::HereEnd { tabs } => self.here.push(HereDocument {
                end: word,
                tabs,
                literal: quoted,
            }),
        }
    }

    fn end(&mut self, found: &mut ShellFound) {
        self.end_word(found);
        self.next = NextWord::Argument;
        let words = std::mem::take(&mut self.words);
        if !words.is_empty() {
            found.commands.push(words);
        }
    }
}

impl ShellLine {
    /// The words of each command of `line`.
    fn commands(line: &str) -> Vec<Vec<String>> {
        let found = Self::read(line, 0);
        let mut commands = found.commands;
        if found.unsure {
            commands.extend(line.split(SHELL_CHARS).map(|piece| {
                shlex::split(piece).unwrap_or_else(|| {
                    piece
                        .replace(['\'', '"'], "")
                        .split_whitespace()
                        .map(str::to_string)
                        .collect()
                })
            }));
        }
        commands.retain(|words| !words.is_empty());
        commands
    }

    fn is_shell(word: &str) -> bool {
        SHELLS.contains(&word.rsplit('/').next().unwrap_or(word))
    }

    fn new(text: &str, depth: usize) -> Self {
        Self {
            chars: text.chars().collect(),
            at: 0,
            depth,
            found: ShellFound::default(),
        }
    }

    /// The commands of a whole text.
    fn read(text: &str, depth: usize) -> ShellFound {
        let mut scan = Self::new(text, depth);
        if depth > MAX_SHELL_DEPTH {
            scan.found.unsure = true;
            return scan.found;
        }
        scan.list(false);
        // `<<` in arithmetic is no here-document, `#` in a pattern is no comment, and the
        // brackets of `case` patterns do not pair.
        let both = |a: &str, b: &str| text.contains(a) && text.contains(b);
        if both("((", "<<") || both("=~", "#") || both("esac", "(") {
            scan.found.unsure = true;
        }
        let mut found = scan.found;
        let reads_input = found.commands.iter().flatten().any(|word| {
            Self::is_shell(word) || ["eval", "source", ".", "ssh"].contains(&word.as_str())
        });
        for input in std::mem::take(&mut found.inputs) {
            if reads_input {
                found.add(Self::read(&input, depth + 1));
            }
        }
        found
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn take(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }

    /// Goes past `c` when it is next.
    fn skip(&mut self, c: char) -> bool {
        let next = self.peek() == Some(c);
        self.at += usize::from(next);
        next
    }

    /// Reads commands to the end, or to the bracket that closes `$(`.
    fn list(&mut self, in_brackets: bool) {
        let mut command = ShellCommand::new();
        let mut open = 0_usize;
        // A `#` here starts a comment.
        let mut fresh = true;
        while let Some(c) = self.take() {
            let was_fresh = std::mem::replace(&mut fresh, false);
            match c {
                '\\' => match self.take() {
                    Some('\n') => fresh = was_fresh,
                    Some(c) => {
                        command.text().push(c);
                        command.quoted = true;
                    }
                    None => {}
                },
                '\'' => {
                    command.quoted = true;
                    self.single_quoted(command.text(), false);
                }
                '"' => {
                    command.quoted = true;
                    self.double_quoted(command.text(), Some('"'));
                }
                '$' if self.skip('\'') => {
                    command.quoted = true;
                    self.single_quoted(command.text(), true);
                }
                '$' if self.peek() == Some('"') => {}
                '$' | '`' => self.expansion(c, command.text(), false),
                '#' if was_fresh => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                '<' | '>' if self.skip('(') => {
                    command.text().push_str("<()");
                    self.substitution();
                }
                '<' | '>' => {
                    self.redirect(c, &mut command);
                    fresh = true;
                }
                '&' if self.skip('>') => {
                    self.redirect('>', &mut command);
                    fresh = true;
                }
                '\n' => {
                    command.end(&mut self.found);
                    for document in std::mem::take(&mut command.here) {
                        self.here_document(&document);
                    }
                    fresh = true;
                }
                ';' | '|' | '&' | '(' => {
                    command.end(&mut self.found);
                    open += usize::from(c == '(');
                    fresh = true;
                }
                ')' => {
                    command.end(&mut self.found);
                    if in_brackets && open == 0 {
                        self.found.unsure |= !command.here.is_empty();
                        return;
                    }
                    open = open.saturating_sub(1);
                    fresh = true;
                }
                '{' | '}' => command.end(&mut self.found),
                c if c.is_whitespace() => {
                    command.end_word(&mut self.found);
                    fresh = true;
                }
                c => command.text().push(c),
            }
        }
        command.end(&mut self.found);
        // A bracket or a here-document without an end.
        self.found.unsure |= in_brackets || !command.here.is_empty();
    }

    /// A redirect; `c` (`<` or `>`) is read.
    fn redirect(&mut self, c: char, command: &mut ShellCommand) {
        // The descriptor in `2>file`.
        let descriptor = !command.quoted
            && command
                .word
                .as_ref()
                .is_some_and(|word| word.chars().all(|c| c.is_ascii_digit()));
        if descriptor {
            command.word = None;
        } else {
            command.end_word(&mut self.found);
        }
        command.next = NextWord::Target;
        if c == '<' && self.skip('<') {
            command.next = if self.skip('<') {
                NextWord::HereString
            } else {
                NextWord::HereEnd {
                    tabs: self.skip('-'),
                }
            };
        } else {
            // `>>`, `>|`, `>&`, `<&`, `<>`.
            let _ = self.skip('>') || self.skip('|') || self.skip('&');
        }
    }

    /// The text to the closing `'`; with `escapes` (`$'…'`) a backslash keeps a quote.
    fn single_quoted(&mut self, word: &mut String, escapes: bool) {
        while let Some(c) = self.take() {
            match c {
                '\'' => return,
                '\\' if escapes => word.extend(self.take()),
                c => word.push(c),
            }
        }
        self.found.unsure = true;
    }

    /// Text with substitutions to `end`, or to the end of the text.
    fn double_quoted(&mut self, word: &mut String, end: Option<char>) {
        while let Some(c) = self.take() {
            match c {
                c if Some(c) == end => return,
                '\\' => match self.take() {
                    Some('\n') | None => {}
                    Some(c) => {
                        if !['$', '`', '"', '\\'].contains(&c) {
                            word.push('\\');
                        }
                        word.push(c);
                    }
                },
                '$' | '`' => self.expansion(c, word, true),
                c => word.push(c),
            }
        }
        self.found.unsure |= end.is_some();
    }

    /// What follows a `$` or a backtick that is read. The word keeps a mark for it.
    fn expansion(&mut self, c: char, word: &mut String, in_quotes: bool) {
        word.push(c);
        if c == '`' {
            self.backticks();
        } else if self.skip('(') {
            word.push_str("()");
            self.substitution();
        } else if self.skip('{') {
            self.parameter(word, in_quotes);
        }
    }

    /// The commands of `$(…)`; the opening bracket is read.
    fn substitution(&mut self) {
        if self.depth >= MAX_SHELL_DEPTH {
            self.found.unsure = true;
            return;
        }
        self.depth += 1;
        self.list(true);
        self.depth -= 1;
    }

    /// The commands between backticks; the first one is read.
    fn backticks(&mut self) {
        let mut text = String::new();
        while let Some(c) = self.take() {
            match c {
                '`' => {
                    let inner = Self::read(&text, self.depth + 1);
                    self.found.add(inner);
                    return;
                }
                '\\' => match self.take() {
                    Some(c @ ('`' | '\\' | '$')) => text.push(c),
                    Some(c) => text.extend(['\\', c]),
                    None => {}
                },
                c => text.push(c),
            }
        }
        self.found.unsure = true;
    }

    /// `${…}`; the opening brace is read.
    fn parameter(&mut self, word: &mut String, in_quotes: bool) {
        if self.depth >= MAX_SHELL_DEPTH {
            self.found.unsure = true;
            return;
        }
        self.depth += 1;
        word.push('{');
        loop {
            let Some(c) = self.take() else {
                self.found.unsure = true;
                break;
            };
            match c {
                '}' => {
                    word.push('}');
                    break;
                }
                '\\' => word.extend(self.take()),
                // In double quotes it depends on the operator whether this is a quote.
                '\'' if in_quotes => self.found.unsure = true,
                '\'' => self.single_quoted(word, false),
                '"' => self.double_quoted(word, Some('"')),
                '$' | '`' => self.expansion(c, word, in_quotes),
                c => word.push(c),
            }
        }
        self.depth -= 1;
    }

    /// The lines of a here-document, to its end word.
    fn here_document(&mut self, document: &HereDocument) {
        let HereDocument { end, tabs, literal } = document;
        let mut text = String::new();
        loop {
            if self.peek().is_none() {
                self.found.unsure = true;
                break;
            }
            let mut line = String::new();
            while let Some(c) = self.take().filter(|c| *c != '\n') {
                line.push(c);
            }
            let bare = if *tabs {
                line.trim_start_matches('\t')
            } else {
                line.as_str()
            };
            if bare == end {
                break;
            }
            text.push_str(bare);
            text.push('\n');
        }
        if !literal {
            let mut inner = Self::new(&text, self.depth + 1);
            if inner.depth > MAX_SHELL_DEPTH {
                inner.found.unsure = true;
            } else {
                inner.double_quoted(&mut String::new(), None);
            }
            self.found.add(inner.found);
        }
        self.found.inputs.push(text);
    }
}

impl ShellFound {
    fn add(&mut self, other: Self) {
        let Self {
            commands,
            inputs,
            unsure,
        } = other;
        self.commands.extend(commands);
        self.inputs.extend(inputs);
        self.unsure |= unsure;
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
            // Quotes in a comment or a here-document hide nothing after it.
            "# don't stop\ncd x\ncargo test",
            "ls # it's\ncargo test",
            "cat <<EOF\ndon't\nEOF\ncargo test # it's",
            "cat <<-'E F'\n\tdon't\n\tE F\ncargo test",
            "cat <<A <<B | head\n'\nA\n\"\nB\ncargo test",
            "cat <<EOF\n$(cargo test)\nEOF",
            "bash <<EOF\ncargo test\nEOF",
            "cat <<'EOF' | sh -s\ncargo test\nEOF",
            "bash <<< 'cargo test'",
            // Redirects are no words of the command, wherever they stand.
            ">/dev/null cargo test",
            "2>&1 >out cargo test",
            "cargo 2> /dev/null test",
            "&>log cargo test",
            "cat < <(cargo test)",
            // Every shell flag before the script.
            "bash -x -c 'cargo test'",
            "bash -euo pipefail -c 'cargo test'",
            "bash -o pipefail -c 'cargo test'",
            "bash -c -x 'cargo test'",
            "bash --norc -c -- 'cargo test'",
            "bash --rcfile x -c 'cargo test'",
            // Nested quotes.
            "echo \"$(echo '\"')\"; cargo test; echo ''",
            "echo $'it\\'s'; cargo test; echo ''",
            "echo ${#x} 'a'; cargo test",
            "echo ${x:-a #b}; cargo test",
            // Not read for sure: split at every operator.
            "cat <<EOF\nno end; cargo test",
            "echo 'open; cargo test",
            "echo $((1<<2))\ncargo test\n2))",
            "x=\"$(case a in a) cargo test;; esac)\"",
            "[[ a =~ #b ]] && cargo test",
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
            "ls\n# cargo test\nls",
            "cat > notes <<'EOF'\ncargo test\n$(cargo test)\nEOF",
            "cat <<EOF\ncargo test\nEOF",
            "echo x > cargo test",
            "bash -x run.sh -c 'cargo test'",
        ] {
            assert_eq!(action(line), None, "{line}");
        }
        // Many levels do not overflow the stack; they are split at every operator.
        let deep = format!("echo {}cargo test", "\"$(echo ".repeat(20_000));
        assert_eq!(
            action(&format!("{deep}; cargo test")),
            Some(RuleAction::Deny)
        );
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
