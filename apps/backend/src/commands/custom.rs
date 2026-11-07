//! Custom commands (#263 P2): Markdown files in `.connor/commands/*.md` become `/name`.
//!
//! The format matches Claude Code (`.claude/commands`) and opencode (`.opencode/commands`):
//! optional YAML frontmatter (`description`, `argument-hint`, `model`, `scope`) and a body
//! that is the prompt template. `$ARGUMENTS` is the whole argument text, `$1`, `$2`, … are
//! the words (quotes keep spaces). A template with no placeholder gets the arguments
//! appended. Unknown frontmatter keys (`allowed-tools`, `agent`, …) are ignored.
//!
//! Files load from the repo root and from every folder on the way down to the thread's
//! scope (`a/.connor/commands` serves threads scoped at `a` or below). A deeper folder
//! wins a name clash. A built-in command always wins; the custom file is skipped with a
//! warning. Files are read again on each use, so an edit shows at once.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::CommandHelpers;
use crate::scope::ScopeHelpers;

/// The folder, under the repo root or a component folder, that holds custom commands.
pub const CUSTOM_DIR: &str = ".connor/commands";

/// Files larger than this are skipped (a prompt template, not a document).
const MAX_FILE_BYTES: u64 = 64 * 1024;

/// One custom command file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomCommand {
    /// The file stem, without the `/`.
    pub name: String,
    /// One line for popups and `/help`; empty when the file gives none.
    pub description: String,
    /// What to type after the name (`<file> [focus]`); shown in usage lines.
    pub argument_hint: Option<String>,
    /// `provider/model`: the thread switches to it before the prompt is sent.
    pub model: Option<String>,
    /// Repo-relative component folder to run in; a different scope starts a new thread.
    pub scope: Option<String>,
    /// The prompt template (the file without its frontmatter).
    pub template: String,
    /// Repo-relative path of the file.
    pub source: String,
}

impl CustomCommand {
    /// `/name <hint>` or `/name [arguments]`.
    pub fn usage(&self) -> String {
        match self.argument_hint.as_deref() {
            Some(hint) => format!("/{} {hint}", self.name),
            None => format!("/{} [arguments]", self.name),
        }
    }

    /// The description, or a line that names the file.
    pub fn summary(&self) -> String {
        if self.description.is_empty() {
            format!("custom command from {}", self.source)
        } else {
            self.description.clone()
        }
    }
}

/// The custom commands for one scope, and why files were skipped.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CustomCommandSet {
    /// Sorted by name.
    pub commands: Vec<CustomCommand>,
    pub warnings: Vec<String>,
}

impl CustomCommandSet {
    pub fn find(&self, name: &str) -> Option<&CustomCommand> {
        let name = name.trim_start_matches('/').to_lowercase();
        self.commands.iter().find(|c| c.name == name)
    }

    /// Commands for the `/` popup: name prefix first, then anywhere in the name.
    pub fn complete(&self, prefix: &str) -> Vec<&CustomCommand> {
        let prefix = prefix.trim_start_matches('/').to_lowercase();
        let starts = self.commands.iter().filter(|c| c.name.starts_with(&prefix));
        let inside = self
            .commands
            .iter()
            .filter(|c| !c.name.starts_with(&prefix) && c.name.contains(&prefix));
        starts.chain(inside).collect()
    }

    /// A typed `/name args` line for a custom command; `None` for a message, `//text`
    /// or a name that is not a custom command.
    pub fn parse<'a>(&'a self, input: &str) -> Option<(&'a CustomCommand, String)> {
        let body = input.trim_start().strip_prefix('/')?;
        if body.starts_with('/') {
            return None;
        }
        let (name, rest) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
        let command = self.find(name)?;
        Some((command, rest.trim().to_string()))
    }
}

/// The frontmatter keys Connor reads. Values may be any YAML (Claude Code writes
/// `argument-hint: [message]`, which YAML reads as a list).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Frontmatter {
    #[serde(default)]
    description: Option<serde_yaml::Value>,
    #[serde(default)]
    argument_hint: Option<serde_yaml::Value>,
    #[serde(default)]
    model: Option<serde_yaml::Value>,
    #[serde(default)]
    scope: Option<serde_yaml::Value>,
}

/// One `.md` file found on disk.
struct CommandFile {
    name: String,
    source: String,
    text: String,
}

pub struct CustomCommands;

impl CustomCommands {
    /// Blocking: the custom commands a thread scoped at `scope` can run. Never fails;
    /// a file that cannot be used is a warning.
    pub fn load(workspace_root: &Path, scope: &str) -> CustomCommandSet {
        let mut by_name: BTreeMap<String, CustomCommand> = BTreeMap::new();
        let mut warnings = Vec::new();
        for folder in ScopeHelpers::folder_chain(scope) {
            for file in Self::files(workspace_root, &folder, &mut warnings) {
                match Self::command(file) {
                    Ok(command) => {
                        // Deeper folders come later in the chain and replace a shallower file.
                        by_name.insert(command.name.clone(), command);
                    }
                    Err(warning) => warnings.push(warning),
                }
            }
        }
        CustomCommandSet {
            commands: by_name.into_values().collect(),
            warnings,
        }
    }

    /// The prompt for `args`: `$ARGUMENTS` is all of it, `$1`, `$2`, … the words
    /// (quotes keep spaces; a missing word is empty). When the template has no
    /// placeholder, non-empty arguments are appended as `Arguments: …`.
    pub fn expand(template: &str, args: &str) -> String {
        let args = args.trim();
        let words = Self::words(args);
        let mut out = String::with_capacity(template.len() + args.len());
        let mut used = false;
        let mut rest = template;
        while let Some(at) = rest.find('$') {
            out.push_str(&rest[..at]);
            let after = &rest[at + 1..];
            if let Some(tail) = after.strip_prefix("ARGUMENTS") {
                out.push_str(args);
                used = true;
                rest = tail;
                continue;
            }
            let digits = after.chars().take_while(char::is_ascii_digit).count();
            match after[..digits].parse::<usize>() {
                Ok(n) if n > 0 => {
                    out.push_str(words.get(n - 1).map_or("", String::as_str));
                    used = true;
                    rest = &after[digits..];
                }
                _ => {
                    out.push('$');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        let mut out = out.trim().to_string();
        if !used && !args.is_empty() {
            out.push_str(&format!("\n\nArguments: {args}"));
        }
        out
    }

    /// The `.md` files of `<folder>/.connor/commands`, sorted by name.
    fn files(workspace_root: &Path, folder: &str, warnings: &mut Vec<String>) -> Vec<CommandFile> {
        let rel_dir = if folder == "." {
            CUSTOM_DIR.to_string()
        } else {
            format!("{folder}/{CUSTOM_DIR}")
        };
        let Ok(entries) = std::fs::read_dir(workspace_root.join(&rel_dir)) else {
            return Vec::new();
        };
        let mut files: Vec<CommandFile> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let is_md = path.extension().is_some_and(|e| e == "md");
                let meta = entry.metadata().ok()?;
                if !is_md || !meta.is_file() {
                    return None;
                }
                let stem = path.file_stem()?.to_string_lossy().into_owned();
                let source = format!("{rel_dir}/{stem}.md");
                if meta.len() > MAX_FILE_BYTES {
                    warnings.push(format!(
                        "{source}: skipped, larger than {} KB",
                        MAX_FILE_BYTES / 1024
                    ));
                    return None;
                }
                match std::fs::read_to_string(&path) {
                    Ok(text) => Some(CommandFile {
                        name: stem,
                        source,
                        text,
                    }),
                    Err(err) => {
                        warnings.push(format!("{source}: cannot read it: {err}"));
                        None
                    }
                }
            })
            .collect();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        files
    }

    /// Validates the name and reads the frontmatter.
    fn command(file: CommandFile) -> Result<CustomCommand, String> {
        let CommandFile { name, source, text } = file;
        if !Self::valid_name(&name) {
            return Err(format!(
                "{source}: skipped, `{name}` is not a command name (use a-z, 0-9 and -)"
            ));
        }
        if CommandHelpers::find(&name).is_some() {
            return Err(format!(
                "{source}: skipped, `/{name}` is a built-in command (built-ins win; rename the file)"
            ));
        }
        let (front, body) = Self::split_frontmatter(&text);
        let front: Frontmatter = match front {
            None => Frontmatter::default(),
            Some(yaml) if yaml.trim().is_empty() => Frontmatter::default(),
            Some(yaml) => serde_yaml::from_str(yaml)
                .or_else(|err| Self::loose_frontmatter(yaml).ok_or(err))
                .map_err(|err| format!("{source}: skipped, bad frontmatter: {err}"))?,
        };
        let template = body.trim().to_string();
        if template.is_empty() {
            return Err(format!("{source}: skipped, the prompt is empty"));
        }
        let model = Self::scalar(front.model);
        if let Some(model) = &model
            && !model.contains('/')
        {
            return Err(format!(
                "{source}: skipped, `model` must be provider/model (got `{model}`)"
            ));
        }
        Ok(CustomCommand {
            name,
            description: Self::scalar(front.description).unwrap_or_default(),
            argument_hint: Self::scalar(front.argument_hint),
            model,
            scope: Self::scalar(front.scope).map(|s| ScopeHelpers::normalize_rel_folder(&s)),
            template,
            source,
        })
    }

    /// Claude Code writes `argument-hint: [file] [focus]`, which is not valid YAML. When
    /// YAML fails, each top-level `key: value` line is read as plain text (quotes
    /// dropped); `None` when a line is neither that, a comment, blank, nor indented.
    fn loose_frontmatter(yaml: &str) -> Option<Frontmatter> {
        let mut front = Frontmatter::default();
        for line in yaml.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || line.starts_with([' ', '\t']) {
                continue;
            }
            let (key, value) = line.split_once(':')?;
            let key = key.trim();
            if key.is_empty()
                || !key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return None;
            }
            let value = value.trim();
            let value = ['"', '\'']
                .iter()
                .find_map(|q| value.strip_prefix(*q).and_then(|v| v.strip_suffix(*q)))
                .unwrap_or(value);
            let value = Some(serde_yaml::Value::String(value.to_string()));
            match key {
                "description" => front.description = value,
                "argument-hint" => front.argument_hint = value,
                "model" => front.model = value,
                "scope" => front.scope = value,
                _ => {}
            }
        }
        Some(front)
    }

    fn valid_name(name: &str) -> bool {
        !name.is_empty()
            && !name.starts_with('-')
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    }

    /// `(frontmatter, body)`. Frontmatter is a `---` line at the very start and the next
    /// `---` line; without both the whole text is the body.
    fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let Some(after) = text
            .strip_prefix("---\n")
            .or_else(|| text.strip_prefix("---\r\n"))
        else {
            return (None, text);
        };
        let mut offset = 0;
        for line in after.split_inclusive('\n') {
            if line.trim_end() == "---" {
                return (Some(&after[..offset]), &after[offset + line.len()..]);
            }
            offset += line.len();
        }
        (None, text)
    }

    /// One line of text from a YAML value: a string or number as it is, a list joined
    /// with spaces (`[file]` → `[file]`), empty or null → `None`.
    fn scalar(value: Option<serde_yaml::Value>) -> Option<String> {
        use serde_yaml::Value;
        let text = match value? {
            Value::String(s) => s,
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Sequence(items) => {
                let parts: Vec<String> = items
                    .into_iter()
                    .filter_map(|v| Self::scalar(Some(v)))
                    .map(|s| format!("[{s}]"))
                    .collect();
                parts.join(" ")
            }
            Value::Null | Value::Mapping(_) | Value::Tagged(_) => return None,
        };
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (!text.is_empty()).then_some(text)
    }

    /// Words of the argument text; quotes keep spaces. An open quote takes the rest.
    fn words(args: &str) -> Vec<String> {
        let mut words = Vec::new();
        let mut current = String::new();
        let mut quote: Option<char> = None;
        let mut started = false;
        for c in args.chars() {
            match quote {
                Some(open) if c == open => quote = None,
                Some(_) => current.push(c),
                None if c == '"' || c == '\'' => {
                    quote = Some(c);
                    started = true;
                }
                None if c.is_whitespace() => {
                    if started {
                        words.push(std::mem::take(&mut current));
                        started = false;
                    }
                }
                None => {
                    current.push(c);
                    started = true;
                }
            }
        }
        if started {
            words.push(current);
        }
        words
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn fixture(files: &[(&str, &str)]) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-custom-commands-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (path, content) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    #[test]
    fn frontmatter_is_read_and_unknown_keys_are_ignored() {
        let dir = fixture(&[(
            ".connor/commands/review-file.md",
            "---\ndescription: Review one file\nargument-hint: [file] [focus]\nmodel: anthropic/claude-sonnet-4-5\nscope: a/\nallowed-tools: Bash(git diff:*)\n---\nReview $1 with focus on $2.\n",
        )]);
        let set = CustomCommands::load(&dir, ".");
        assert!(set.warnings.is_empty(), "{:?}", set.warnings);
        let cmd = set.find("/review-file").unwrap();
        assert_eq!(cmd.description, "Review one file");
        assert_eq!(cmd.argument_hint.as_deref(), Some("[file] [focus]"));
        assert_eq!(cmd.model.as_deref(), Some("anthropic/claude-sonnet-4-5"));
        assert_eq!(cmd.scope.as_deref(), Some("a"));
        assert_eq!(cmd.template, "Review $1 with focus on $2.");
        assert_eq!(cmd.source, ".connor/commands/review-file.md");
        assert_eq!(cmd.usage(), "/review-file [file] [focus]");
    }

    #[test]
    fn a_file_without_frontmatter_is_all_prompt() {
        let dir = fixture(&[(
            ".connor/commands/explain.md",
            "Explain $ARGUMENTS simply.\n",
        )]);
        let set = CustomCommands::load(&dir, "x/y");
        let cmd = set.find("explain").unwrap();
        assert_eq!(cmd.description, "");
        assert_eq!(
            cmd.summary(),
            "custom command from .connor/commands/explain.md"
        );
        assert_eq!(cmd.usage(), "/explain [arguments]");
        assert_eq!(cmd.template, "Explain $ARGUMENTS simply.");
    }

    #[test]
    fn placeholders_expand() {
        let expand = CustomCommands::expand;
        assert_eq!(
            expand("Fix $ARGUMENTS now", " the parser "),
            "Fix the parser now"
        );
        assert_eq!(
            expand("Compare $1 and $2 ($3)", "a.rs \"b c.rs\""),
            "Compare a.rs and b c.rs ()"
        );
        assert_eq!(expand("$10 $1", "a b c d e f g h i j"), "j a");
        assert_eq!(expand("Costs $5? no: $x $", "a"), "Costs ? no: $x $");
        assert_eq!(expand("Say hi", ""), "Say hi");
        assert_eq!(expand("Say hi", "loud"), "Say hi\n\nArguments: loud");
        assert_eq!(
            expand("All: $ARGUMENTS; first: $1", "x y"),
            "All: x y; first: x"
        );
    }

    #[test]
    fn deeper_folders_win_and_only_the_scope_chain_counts() {
        let dir = fixture(&[
            (".connor/commands/test.md", "root test"),
            (".connor/commands/lint.md", "root lint"),
            ("a/.connor/commands/test.md", "a test"),
            ("a/b/.connor/commands/deep.md", "deep"),
            ("c/.connor/commands/other.md", "other"),
        ]);
        let names = |set: &CustomCommandSet| -> Vec<String> {
            set.commands.iter().map(|c| c.name.clone()).collect()
        };
        let root = CustomCommands::load(&dir, ".");
        assert_eq!(names(&root), ["lint", "test"]);
        assert_eq!(root.find("test").unwrap().template, "root test");
        let a = CustomCommands::load(&dir, "a");
        assert_eq!(a.find("test").unwrap().template, "a test");
        assert_eq!(a.find("test").unwrap().source, "a/.connor/commands/test.md");
        let deep = CustomCommands::load(&dir, "a/b/src");
        assert_eq!(names(&deep), ["deep", "lint", "test"]);
        assert!(deep.find("other").is_none());
    }

    #[test]
    fn built_ins_win_and_bad_files_are_warnings() {
        let dir = fixture(&[
            (".connor/commands/help.md", "shadow"),
            (".connor/commands/Bad_Name.md", "x"),
            (".connor/commands/empty.md", "---\ndescription: d\n---\n\n"),
            (
                ".connor/commands/broken.md",
                "---\ndescription: [\nnot a key line\n---\nx",
            ),
            (".connor/commands/model.md", "x"),
            (".connor/commands/badmodel.md", "---\nmodel: gpt\n---\nx"),
            (".connor/commands/notes.txt", "not a command"),
            (".connor/commands/ok.md", "fine"),
        ]);
        let set = CustomCommands::load(&dir, ".");
        let names: Vec<&str> = set.commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["ok"]);
        let warnings = set.warnings.join("\n");
        for want in [
            "help.md: skipped, `/help` is a built-in command",
            "model.md: skipped, `/model` is a built-in command",
            "Bad_Name.md: skipped, `Bad_Name` is not a command name",
            "empty.md: skipped, the prompt is empty",
            "broken.md: skipped, bad frontmatter",
            "badmodel.md: skipped, `model` must be provider/model",
        ] {
            assert!(warnings.contains(want), "missing `{want}` in:\n{warnings}");
        }
    }

    #[test]
    fn typed_lines_and_completion() {
        let dir = fixture(&[
            (".connor/commands/review.md", "r $ARGUMENTS"),
            (".connor/commands/pre-review.md", "p"),
        ]);
        let set = CustomCommands::load(&dir, ".");
        let (cmd, args) = set.parse("  /review src/lib.rs  fast ").unwrap();
        assert_eq!(
            (cmd.name.as_str(), args.as_str()),
            ("review", "src/lib.rs  fast")
        );
        assert!(set.parse("//review").is_none());
        assert!(set.parse("review").is_none());
        assert!(set.parse("/nope").is_none());
        let names: Vec<&str> = set
            .complete("/rev")
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(names, ["review", "pre-review"]);
    }
}
