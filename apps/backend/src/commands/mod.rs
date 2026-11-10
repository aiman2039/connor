//! The slash-command catalog shared by `connor tui` and the web UI.
//!
//! Each group of commands lives in its own file (`thread.rs`, `model.rs`, …) as a
//! `COMMANDS` table, and [`GROUPS`] lists every file once. To add a command, add an
//! entry to the table of its group; nothing else in this module changes. Each surface
//! maps a command name to its own action: the catalog only describes, parses and
//! completes commands.
//!
//! Input rules: a command is recognized only at the start of the input. `//text` is the
//! message `/text`. Arguments are split on whitespace; `"…"` or `'…'` keep spaces. A
//! last argument of kind [`ArgKind::Text`] takes the rest of the line as it is.

mod account;
mod connor;
mod custom;
mod history;
mod input;
mod inspect;
mod mode;
mod model;
mod review;
mod setup;
mod thread;
mod worktree;

use serde::Serialize;
use thiserror::Error;

pub use custom::{CUSTOM_DIR, CustomCommand, CustomCommandSet, CustomCommands};
pub use mode::{ShellHelpers, ShellLine};

/// What an argument names, so a surface can offer a picker for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CommandArgKind"))]
#[serde(rename_all = "lowercase")]
pub enum ArgKind {
    /// Free text. As the last argument it takes the rest of the line.
    Text,
    Thread,
    Model,
    Component,
    Path,
    /// A command name (for `/help <command>`).
    Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CommandArg"))]
pub struct ArgSpec {
    pub name: &'static str,
    pub kind: ArgKind,
    pub required: bool,
}

impl ArgSpec {
    pub const fn required(name: &'static str, kind: ArgKind) -> Self {
        Self {
            name,
            kind,
            required: true,
        }
    }

    pub const fn optional(name: &'static str, kind: ArgKind) -> Self {
        Self {
            name,
            kind,
            required: false,
        }
    }
}

/// Where `/help` lists a command. One group per file in this module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum CommandGroup {
    Thread,
    Model,
    History,
    Worktree,
    Connor,
    Inspect,
    Input,
    Mode,
    Setup,
    Review,
    Account,
}

impl CommandGroup {
    pub const ALL: [Self; 11] = [
        Self::Thread,
        Self::Model,
        Self::History,
        Self::Worktree,
        Self::Connor,
        Self::Inspect,
        Self::Input,
        Self::Mode,
        Self::Setup,
        Self::Review,
        Self::Account,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Thread => "Thread",
            Self::Model => "Model",
            Self::History => "History and context",
            Self::Worktree => "Worktree",
            Self::Connor => "Connor",
            Self::Inspect => "Inspect",
            Self::Input => "Input",
            Self::Mode => "Mode",
            Self::Setup => "Setup",
            Self::Review => "Review",
            Self::Account => "Account",
        }
    }
}

/// The UIs that run commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Tui,
    Web,
}

impl Surface {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tui => "the terminal UI",
            Self::Web => "the web UI",
        }
    }
}

/// The surfaces that offer a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Surfaces {
    pub tui: bool,
    pub web: bool,
}

impl Surfaces {
    pub fn has(self, surface: Surface) -> bool {
        match surface {
            Surface::Tui => self.tui,
            Surface::Web => self.web,
        }
    }
}

/// One command. Build entries with [`CommandSpec::new`] and the `const` setters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct CommandSpec {
    /// Without the `/`.
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub args: &'static [ArgSpec],
    /// One line for popups and `/help`.
    pub summary: &'static str,
    /// More text for `/help <command>`; may be empty.
    pub details: &'static str,
    pub group: CommandGroup,
    pub surfaces: Surfaces,
    /// Needs an open thread.
    pub needs_thread: bool,
    /// Does not change a thread, so it also runs while a run is in progress.
    pub read_only: bool,
}

impl CommandSpec {
    /// A mutating command for both surfaces, with no aliases and no arguments.
    pub const fn new(name: &'static str, group: CommandGroup, summary: &'static str) -> Self {
        Self {
            name,
            aliases: &[],
            args: &[],
            summary,
            details: "",
            group,
            surfaces: Surfaces {
                tui: true,
                web: true,
            },
            needs_thread: false,
            read_only: false,
        }
    }

    pub const fn aliases(self, aliases: &'static [&'static str]) -> Self {
        Self { aliases, ..self }
    }

    pub const fn args(self, args: &'static [ArgSpec]) -> Self {
        Self { args, ..self }
    }

    pub const fn details(self, details: &'static str) -> Self {
        Self { details, ..self }
    }

    pub const fn tui_only(self) -> Self {
        Self {
            surfaces: Surfaces {
                tui: true,
                web: false,
            },
            ..self
        }
    }

    pub const fn web_only(self) -> Self {
        Self {
            surfaces: Surfaces {
                tui: false,
                web: true,
            },
            ..self
        }
    }

    pub const fn needs_thread(self) -> Self {
        Self {
            needs_thread: true,
            ..self
        }
    }

    pub const fn read_only(self) -> Self {
        Self {
            read_only: true,
            ..self
        }
    }

    /// `/name <required> [optional]`.
    pub fn usage(&self) -> String {
        let mut text = format!("/{}", self.name);
        for arg in self.args {
            let name = arg.name;
            if arg.required {
                text.push_str(&format!(" <{name}>"));
            } else {
                text.push_str(&format!(" [{name}]"));
            }
        }
        text
    }

    fn answers_to(&self, name: &str) -> bool {
        self.name == name || self.aliases.contains(&name)
    }
}

/// A command line that parsed: the command and its argument values in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedCommand {
    pub spec: &'static CommandSpec,
    /// One value per given argument; optional arguments at the end may be missing.
    pub args: Vec<String>,
}

impl ParsedCommand {
    /// The canonical name (an alias resolves to it).
    pub fn name(&self) -> &'static str {
        self.spec.name
    }

    pub fn arg(&self, index: usize) -> Option<&str> {
        self.args.get(index).map(String::as_str)
    }
}

/// What the user typed: a message for the model or a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandLine {
    Message(String),
    Command(ParsedCommand),
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CommandError {
    #[error("type a command after `/` (`/help` lists them; `//` sends a `/`)")]
    Empty,
    #[error(
        "unknown command `/{name}`{}",
        .suggestion.map(|s| format!("; did you mean `/{s}`?")).unwrap_or_default()
    )]
    Unknown {
        name: String,
        suggestion: Option<&'static str>,
    },
    #[error("`/{name}` is not available in {surface}")]
    NotHere {
        name: &'static str,
        surface: &'static str,
    },
    #[error("`/{name}` needs <{arg}>; usage: {usage}")]
    MissingArg {
        name: &'static str,
        arg: &'static str,
        usage: String,
    },
    #[error("`/{name}` takes at most {max} argument(s); usage: {usage}")]
    TooManyArgs {
        name: &'static str,
        max: usize,
        usage: String,
    },
    #[error("`/{name}`: a quote is not closed")]
    OpenQuote { name: &'static str },
}

/// A group and its `/help` heading, in catalog order.
#[derive(Clone, Copy, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct GroupView {
    pub id: CommandGroup,
    pub label: &'static str,
}

/// `GET /api/commands`.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CommandCatalog {
    pub groups: Vec<GroupView>,
    pub commands: Vec<&'static CommandSpec>,
    /// Custom commands of the thread's scope (`?thread=`), else of the repo root.
    pub custom: CustomCommandSet,
}

/// Every group file, once, in `/help` order. A new group file adds one line here.
const GROUPS: &[(CommandGroup, &[CommandSpec])] = &[
    (CommandGroup::Thread, thread::COMMANDS),
    (CommandGroup::Model, model::COMMANDS),
    (CommandGroup::History, history::COMMANDS),
    (CommandGroup::Worktree, worktree::COMMANDS),
    (CommandGroup::Connor, connor::COMMANDS),
    (CommandGroup::Inspect, inspect::COMMANDS),
    (CommandGroup::Input, input::COMMANDS),
    (CommandGroup::Mode, mode::COMMANDS),
    (CommandGroup::Setup, setup::COMMANDS),
    (CommandGroup::Review, review::COMMANDS),
    (CommandGroup::Account, account::COMMANDS),
];

/// Largest edit distance a "did you mean" suggestion may have.
const SUGGEST_DISTANCE: usize = 2;

pub struct CommandHelpers;

impl CommandHelpers {
    /// Every command of every group, in `/help` order.
    pub fn catalog() -> Vec<&'static CommandSpec> {
        GROUPS
            .iter()
            .flat_map(|(_, commands)| commands.iter())
            .collect()
    }

    /// The catalog with its group headings and the custom commands (for the web).
    pub fn catalog_view(custom: CustomCommandSet) -> CommandCatalog {
        CommandCatalog {
            groups: GROUPS
                .iter()
                .map(|(id, _)| GroupView {
                    id: *id,
                    label: id.label(),
                })
                .collect(),
            commands: Self::catalog(),
            custom,
        }
    }

    /// The command with this name or alias (without `/`, any case).
    pub fn find(name: &str) -> Option<&'static CommandSpec> {
        let name = name.trim_start_matches('/').to_lowercase();
        Self::catalog().into_iter().find(|c| c.answers_to(&name))
    }

    /// Splits user input into a message or a command for `surface`.
    pub fn parse(input: &str, surface: Surface) -> Result<CommandLine, CommandError> {
        let start = input.trim_start();
        let Some(body) = start.strip_prefix('/') else {
            return Ok(CommandLine::Message(input.to_string()));
        };
        if body.starts_with('/') {
            return Ok(CommandLine::Message(body.to_string()));
        }
        let (name, rest) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
        if name.is_empty() {
            return Err(CommandError::Empty);
        }
        let spec = Self::resolve(name, surface)?;
        let args = Self::args(spec, rest)?;
        Ok(CommandLine::Command(ParsedCommand { spec, args }))
    }

    /// Commands for a popup: `prefix` (with or without `/`) matches the start of a
    /// name, then of an alias, then anywhere in a name. Catalog order within each rank.
    pub fn complete(prefix: &str, surface: Surface) -> Vec<&'static CommandSpec> {
        let prefix = prefix.trim_start_matches('/').to_lowercase();
        let mut ranked: Vec<(u8, &'static CommandSpec)> = Self::catalog()
            .into_iter()
            .filter(|c| c.surfaces.has(surface))
            .filter_map(|c| Self::rank(c, &prefix).map(|rank| (rank, c)))
            .collect();
        ranked.sort_by_key(|(rank, _)| *rank);
        ranked.into_iter().map(|(_, c)| c).collect()
    }

    /// The closest command name for a typo, or the only command that starts with it.
    pub fn suggest(name: &str, surface: Surface) -> Option<&'static str> {
        let name = name.trim_start_matches('/').to_lowercase();
        let offered: Vec<&'static CommandSpec> = Self::catalog()
            .into_iter()
            .filter(|c| c.surfaces.has(surface))
            .collect();
        let starts: Vec<&&CommandSpec> = offered
            .iter()
            .filter(|c| c.name.starts_with(&name))
            .collect();
        if let [only] = starts.as_slice() {
            return Some(only.name);
        }
        offered
            .iter()
            .flat_map(|c| {
                let name = name.as_str();
                std::iter::once(c.name)
                    .chain(c.aliases.iter().copied())
                    .map(move |word| (strsim::damerau_levenshtein(name, word), c.name))
            })
            .filter(|(distance, word)| *distance <= SUGGEST_DISTANCE && *distance < word.len())
            .min_by_key(|(distance, _)| *distance)
            .map(|(_, word)| word)
    }

    fn rank(spec: &CommandSpec, prefix: &str) -> Option<u8> {
        if spec.name.starts_with(prefix) {
            Some(0)
        } else if spec.aliases.iter().any(|a| a.starts_with(prefix)) {
            Some(1)
        } else if spec.name.contains(prefix) {
            Some(2)
        } else {
            None
        }
    }

    fn resolve(name: &str, surface: Surface) -> Result<&'static CommandSpec, CommandError> {
        let Some(spec) = Self::find(name) else {
            return Err(CommandError::Unknown {
                name: name.to_string(),
                suggestion: Self::suggest(name, surface),
            });
        };
        if !spec.surfaces.has(surface) {
            return Err(CommandError::NotHere {
                name: spec.name,
                surface: surface.label(),
            });
        }
        Ok(spec)
    }

    /// One value per argument. A last `Text` argument takes the rest of the line.
    fn args(spec: &'static CommandSpec, rest: &str) -> Result<Vec<String>, CommandError> {
        let mut values = Vec::new();
        let mut cursor = rest.trim();
        for (index, arg) in spec.args.iter().enumerate() {
            if cursor.is_empty() {
                break;
            }
            if index + 1 == spec.args.len() && arg.kind == ArgKind::Text {
                values.push(Self::unquote(cursor));
                cursor = "";
                break;
            }
            let (value, after) =
                Self::token(cursor).ok_or(CommandError::OpenQuote { name: spec.name })?;
            values.push(value);
            cursor = after.trim_start();
        }
        if !cursor.is_empty() {
            return Err(CommandError::TooManyArgs {
                name: spec.name,
                max: spec.args.len(),
                usage: spec.usage(),
            });
        }
        if let Some(missing) = spec.args.iter().skip(values.len()).find(|a| a.required) {
            return Err(CommandError::MissingArg {
                name: spec.name,
                arg: missing.name,
                usage: spec.usage(),
            });
        }
        Ok(values)
    }

    /// The first word of `text` (quotes keep spaces and are dropped) and what follows.
    /// `None` when a quote is not closed.
    fn token(text: &str) -> Option<(String, &str)> {
        let mut value = String::new();
        let mut quote: Option<char> = None;
        for (at, c) in text.char_indices() {
            match quote {
                Some(open) if c == open => quote = None,
                Some(_) => value.push(c),
                None if c == '"' || c == '\'' => quote = Some(c),
                None if c.is_whitespace() => return Some((value, &text[at..])),
                None => value.push(c),
            }
        }
        quote.is_none().then_some((value, ""))
    }

    /// `"a b"` → `a b`; any other text stays as it is.
    fn unquote(text: &str) -> String {
        for q in ['"', '\''] {
            if let Some(inner) = text
                .strip_prefix(q)
                .and_then(|t| t.strip_suffix(q))
                .filter(|inner| !inner.contains(q))
            {
                return inner.to_string();
            }
        }
        text.to_string()
    }
}

#[cfg(test)]
mod tests;
