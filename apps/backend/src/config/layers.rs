//! Layered settings. Each key in [`SETTING_KEYS`] takes its value from the first source
//! that sets it, highest first:
//!
//! 1. managed `~/.connor/settings.managed.jsonc`: a key set here is locked. Nothing below
//!    it, and no command-line flag, can change it; `connor config show --origin` gives
//!    the reason.
//! 2. the key's `CONNOR_*` environment variable (as before this file existed);
//! 3. repo-local `<repo>/.connor/settings.local.jsonc` (git-ignored);
//! 4. repo-shared `<repo>/.connor.jsonc` (committed). It cannot set a per-machine key
//!    (model, notifications, worktrees): that value is ignored, with the reason;
//! 5. user `~/.connor/settings.jsonc`;
//! 6. the built-in default.
//!
//! A key is written as nested objects: `{ "model": { "provider": "openrouter" } }` sets
//! `model.provider`. `true` / `false` mean `on` / `off`. `notify` is a value, or an object
//! `{ "kinds": "blocked" }` that sets `notify.kinds`.
//!
//! Security: no key here makes Connor run repo code or turns a safety check off
//! (`hooks`, `mcp`, `checks` stay in `.connor.jsonc` behind the repo trust gate; `copy` and
//! `scripts` may also be in the local file of the main checkout, read by
//! `agent::worktrees`, behind the same gate; `CONNOR_SANDBOX`, `CONNOR_TURN_GATE` and
//! `CONNOR_TRUST_REPO` stay environment only), so a committed file cannot get past the
//! trust gate through a setting. Agent commands cannot write the local file (sandbox), and
//! an agent write to it needs approval.
//!
//! `mcp.passKeys` ([`LayeredSettings::mcp_pass_keys`]) names, per MCP server, provider key
//! variables that server may receive. Only the managed and user files can set it (#609).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Serialize;
use serde_json::Value;

pub const MANAGED_FILE: &str = ".connor/settings.managed.jsonc";
pub const USER_FILE: &str = ".connor/settings.jsonc";
/// The first two lines of a new [`USER_FILE`].
const USER_HEADER: &str = "// Your Connor settings, for every repo. Remove `//` before a line to change it.\n// All keys: https://github.com/aiman2039/connor/blob/master/docs/agent.md#settings\n";

/// Every key of [`USER_FILE`]: the top-level key, the comment above its example, and the
/// example as a comment (the template). [`LayeredSettings::update_user_file`] adds the
/// lines of a key that a file has neither as a value nor as a comment.
const USER_KEY_COMMENTS: [(&str, &[&str]); 12] = [
    (
        "model",
        &[
            "  // The model of new threads: `provider` (anthropic, openai, openrouter,",
            "  // <provider>:<id>, cli:<id>), `name`, `effort`, and `fallback` (targets to start",
            "  // a new thread on when the provider is rate limited; off by default).",
            "  // \"model\": { \"provider\": \"anthropic\", \"effort\": \"high\" },",
        ],
    ),
    (
        "context",
        &[
            "  // Conversation tokens kept before Connor compacts the thread.",
            "  // \"context\": { \"window\": 150000 }, // default: the model's own window",
        ],
    ),
    (
        "permissions",
        &[
            "  // A command, MCP call or write outside the scope: \"auto\" runs it without",
            "  // asking, \"ask\" stops before each call that needs approval.",
            "  // \"permissions\": \"auto\",",
        ],
    ),
    (
        "notify",
        &[
            "  // Notifications when a thread needs you or ends: true, false, or",
            "  // { \"kinds\": \"blocked\" } (or \"done\").",
            "  // \"notify\": true,",
        ],
    ),
    (
        "steps",
        &[
            "  // The agent's steps in the chat: \"short\" folds reads and commands into",
            "  // one line; one line for each step is \"each\"; with their output is \"full\".",
            "  // \"steps\": \"short\",",
        ],
    ),
    (
        "worktrees",
        &[
            "  // A git worktree for each new agent thread.",
            "  // \"worktrees\": true,",
        ],
    ),
    (
        "feedback",
        &[
            "  // Record your decisions on machine suggestions in the repo's feedback log.",
            "  // \"feedback\": true,",
        ],
    ),
    (
        "tools",
        &[
            "  // Fetch a missing pinned indexer: \"ask\" (the default) or \"on\" (never ask).",
            "  // \"tools\": { \"fetch\": \"ask\" },",
        ],
    ),
    (
        "index",
        &[
            "  // Indexers to leave off on purpose, comma-separated: rust, typescript, python, go.",
            "  // \"index\": { \"skip\": \"python,go\" },",
        ],
    ),
    (
        "rules",
        &[
            "  // Estimated tokens of rule files before Connor warns that they are too long.",
            "  // \"rules\": { \"budgetTokens\": 128000 },",
        ],
    ),
    (
        "threads",
        &[
            "  // Runs of CLI children that one lead thread may start.",
            "  // \"threads\": { \"cliRuns\": 10 },",
        ],
    ),
    (
        "mcp",
        &[
            "  // Provider key variables an MCP server may receive (docs/agent.md \"MCP servers\").",
            "  // \"mcp\": { \"passKeys\": { \"docs\": [\"ANTHROPIC_API_KEY\"] } }",
        ],
    ),
];

/// A new [`USER_FILE`]: every key as a comment, so it sets nothing.
fn user_template() -> String {
    let mut out = String::from(USER_HEADER);
    out.push_str("{\n");
    for (_, lines) in USER_KEY_COMMENTS {
        for line in lines {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str("}\n");
    out
}
pub const LOCAL_FILE: &str = ".connor/settings.local.jsonc";
pub const SHARED_FILE: &str = ".connor.jsonc";

/// One setting: its key in the files and the environment variable that sets it.
#[derive(Debug)]
pub struct SettingKey {
    pub key: &'static str,
    pub env: &'static str,
    /// The built-in value, as shown by `connor config show`.
    pub default: &'static str,
    /// A per-machine key: the committed `.connor.jsonc` cannot set it.
    pub personal: bool,
    /// A user-level key: neither repo file (`.connor.jsonc`, `.connor/settings.local.jsonc`)
    /// can set it, so a repo cannot turn it on.
    pub user_only: bool,
}

pub const SETTING_KEYS: [SettingKey; 14] = [
    SettingKey {
        key: "model.provider",
        env: "CONNOR_PROVIDER",
        default: "anthropic",
        personal: true,
        user_only: false,
    },
    SettingKey {
        key: "model.name",
        env: "CONNOR_MODEL",
        default: "(the provider's default)",
        personal: true,
        user_only: false,
    },
    SettingKey {
        key: "model.effort",
        env: "CONNOR_EFFORT",
        default: "high",
        personal: true,
        user_only: false,
    },
    SettingKey {
        key: "model.fallback",
        env: "CONNOR_FALLBACK",
        default: "off",
        personal: true,
        user_only: false,
    },
    SettingKey {
        key: "context.window",
        env: "CONNOR_CONTEXT_WINDOW",
        default: "model",
        personal: true,
        user_only: false,
    },
    SettingKey {
        key: "notify",
        env: "CONNOR_NOTIFY",
        default: "on",
        personal: true,
        user_only: false,
    },
    SettingKey {
        key: "steps",
        env: "CONNOR_STEPS",
        default: "short",
        personal: true,
        user_only: false,
    },
    SettingKey {
        key: "worktrees",
        env: "CONNOR_WORKTREES",
        default: "on",
        personal: true,
        user_only: false,
    },
    SettingKey {
        key: "feedback",
        env: "CONNOR_FEEDBACK",
        default: "on",
        personal: false,
        user_only: false,
    },
    SettingKey {
        key: "tools.fetch",
        env: "CONNOR_FETCH_TOOLS",
        default: "ask",
        personal: true,
        user_only: true,
    },
    SettingKey {
        key: "index.skip",
        env: "CONNOR_SKIP_INDEX",
        default: "(none)",
        personal: true,
        user_only: true,
    },
    SettingKey {
        key: "permissions",
        env: "CONNOR_PERMISSIONS",
        default: "auto",
        personal: true,
        user_only: true,
    },
    SettingKey {
        key: "rules.budgetTokens",
        env: "CONNOR_RULES_BUDGET_TOKENS",
        default: "128000",
        personal: false,
        user_only: false,
    },
    SettingKey {
        key: "threads.cliRuns",
        env: "CONNOR_THREADS_CLI_RUNS",
        default: "10",
        personal: true,
        user_only: true,
    },
];

/// Other paths of a key in the files: `notify` may also be written as `notify.kinds`.
const ALIASES: [(&str, &str); 1] = [("notify", "notify.kinds")];

/// `mcp.passKeys`: per MCP server, the provider key variables it may receive. Read only
/// from the managed and user files (#609); a repo file that sets it is ignored.
pub const MCP_PASS_KEYS: &str = "mcp.passKeys";

/// The resolved `mcp.passKeys`: per server, its key names and where they come from.
#[derive(Clone, Debug, Default)]
pub struct McpPassKeys {
    pub servers: BTreeMap<String, (Vec<String>, SettingOrigin)>,
    pub ignored: Vec<IgnoredSetting>,
}

/// A key that the managed file locks, for a UI that offers other values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingLock {
    pub key: String,
    pub value: String,
    /// `locked by managed settings (<file>)`.
    pub reason: String,
}

/// Where a value comes from, highest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsLayer {
    Managed,
    Env,
    Local,
    Shared,
    User,
    Default,
}

impl SettingsLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::Env => "env",
            Self::Local => "local",
            Self::Shared => "shared",
            Self::User => "user",
            Self::Default => "default",
        }
    }
}

/// A layer and its file, variable, or `built-in`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingOrigin {
    pub layer: SettingsLayer,
    pub source: String,
}

/// A value that a layer sets but that does not count, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IgnoredSetting {
    pub origin: SettingOrigin,
    pub value: String,
    pub reason: String,
}

/// The value of one key. `value` is `None` when only the built-in default applies.
#[derive(Clone, Debug)]
pub struct ResolvedSetting {
    pub key: &'static SettingKey,
    pub value: Option<String>,
    pub origin: SettingOrigin,
    pub ignored: Vec<IgnoredSetting>,
}

impl ResolvedSetting {
    /// The value, else the default as text.
    pub fn shown(&self) -> &str {
        self.value.as_deref().unwrap_or(self.key.default)
    }
}

struct LayerFile {
    layer: SettingsLayer,
    path: PathBuf,
    value: Option<Value>,
}

/// The settings files of one repo and user. The environment is read at each lookup.
pub struct LayeredSettings {
    files: Vec<LayerFile>,
    home: Option<PathBuf>,
}

static GLOBAL: OnceLock<LayeredSettings> = OnceLock::new();

impl LayeredSettings {
    /// Reads the four files; a missing file is an empty layer. A managed, local or user
    /// file that does not parse is an error. A broken `.connor.jsonc` only gives a
    /// warning, because `connor check` reports it.
    pub fn load(home: Option<&Path>, root: &Path) -> Result<Self, String> {
        let mut paths = Vec::new();
        if let Some(home) = home {
            paths.push((SettingsLayer::Managed, home.join(MANAGED_FILE)));
        }
        paths.push((SettingsLayer::Local, root.join(LOCAL_FILE)));
        paths.push((SettingsLayer::Shared, root.join(SHARED_FILE)));
        if let Some(home) = home {
            paths.push((SettingsLayer::User, home.join(USER_FILE)));
        }
        let mut files = Vec::new();
        for (layer, path) in paths {
            let value = match Self::read(&path) {
                Ok(value) => value,
                Err(err) if layer == SettingsLayer::Shared => {
                    tracing::warn!("settings: {err}");
                    None
                }
                Err(err) => return Err(err),
            };
            files.push(LayerFile { layer, path, value });
        }
        Ok(Self {
            files,
            home: home.map(Path::to_path_buf),
        })
    }

    /// The user's home folder these settings were read from; `None` without one.
    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    /// [`Self::load`] for `root` and `HOME`, kept for this process. Later calls do nothing.
    pub fn init_global(root: &Path) -> Result<(), String> {
        if GLOBAL.get().is_some() {
            return Ok(());
        }
        let home = crate::scope::UserHome::dir();
        let settings = Self::load(home.as_deref(), root)?;
        let _ = GLOBAL.set(settings);
        Ok(())
    }

    /// Makes the user file on the first start, with every line a comment, so it sets
    /// nothing. Never changes a file that exists. True when it was made.
    pub fn create_user_file(home: &Path) -> std::io::Result<bool> {
        use std::io::Write as _;
        let path = home.join(USER_FILE);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        match std::fs::File::create_new(&path) {
            Ok(mut file) => file.write_all(user_template().as_bytes()).map(|()| true),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Adds the commented lines ([`USER_KEY_COMMENTS`]) of the keys that [`USER_FILE`] does
    /// not have yet, as values nor as comments; makes the file when it is missing. Never
    /// changes, moves or removes anything already in the file: lines are added before its
    /// closing `}`, and only after the old and the new text parse to the same values. A
    /// file that is not a valid JSONC object is left alone. True when it changed the file.
    pub fn update_user_file(home: &Path) -> std::io::Result<bool> {
        let path = home.join(USER_FILE);
        // The file can be a link into a dotfiles folder: the link stays.
        let real = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let text = match std::fs::read_to_string(&real) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Self::create_user_file(home);
            }
            Err(err) => return Err(err),
        };
        let Some(new) = Self::added_user_text(&text) else {
            return Ok(false);
        };
        crate::scope::AtomicFile::write(&real, new.as_bytes())?;
        Ok(true)
    }

    /// `text` with the comment lines of the keys it has neither as a value nor as a comment,
    /// added before the closing `}` of its top-level object. `None` when there is nothing to
    /// add, the text is not a JSONC object, or the check before writing fails.
    fn added_user_text(text: &str) -> Option<String> {
        let Value::Object(have) =
            jsonc_parser::parse_to_serde_value(text, &Default::default()).ok()??
        else {
            return None;
        };
        let commented = |key: &str| {
            let named = format!("\"{key}\"");
            text.lines().any(|line| {
                let line = line.trim_start();
                line.starts_with("//") && line.contains(&named)
            })
        };
        let mut add: Vec<&str> = Vec::new();
        for (key, lines) in USER_KEY_COMMENTS {
            if have.contains_key(key) || commented(key) {
                continue;
            }
            add.extend_from_slice(lines);
        }
        if add.is_empty() {
            return None;
        }
        let close = Self::root_close(text)?;
        let (before, after) = text.split_at(close);
        let mut inserted = String::new();
        if !before.ends_with('\n') {
            inserted.push('\n');
        }
        for line in &add {
            inserted.push_str(line);
            inserted.push('\n');
        }
        let new = format!("{before}{inserted}{after}");
        // The check before a write: the new text without the added lines is the old text,
        // byte for byte, and both parse to the same JSON value, so no value the user set
        // changed. Any doubt leaves the file as it is.
        let old_value = jsonc_parser::parse_to_serde_value(text, &Default::default()).ok()?;
        let new_value = jsonc_parser::parse_to_serde_value(&new, &Default::default()).ok()?;
        let same_text = before.len() + after.len() == text.len()
            && new.len() == before.len() + inserted.len() + after.len()
            && new.starts_with(before)
            && new[before.len() + inserted.len()..] == *after
            && new[before.len()..before.len() + inserted.len()] == *inserted;
        (same_text && old_value == new_value).then_some(new)
    }

    /// `text`'s top-level object closing `}`: skips strings and comments (`//`, `/* */`) and
    /// counts the braces. `None` when the braces do not balance.
    fn root_close(text: &str) -> Option<usize> {
        let bytes = text.as_bytes();
        let mut depth = 0usize;
        let mut i = 0;
        let mut in_string = false;
        let mut escaped = false;
        while i < bytes.len() {
            let byte = bytes[i];
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
                i += 1;
                continue;
            }
            match byte {
                b'"' => in_string = true,
                b'/' if bytes.get(i + 1) == Some(&b'/') => {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                    continue;
                }
                b'/' if bytes.get(i + 1) == Some(&b'*') => {
                    i += 2;
                    while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                        i += 1;
                    }
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
            i += 1;
        }
        None
    }

    /// Writes `values` (dotted key, value) into the user file; `None` removes the key. The
    /// rest of the file, comments too, stays. The settings of this process do not change.
    pub fn save_user(home: &Path, values: &[(&str, Option<&str>)]) -> Result<(), String> {
        use jsonc_parser::cst::{CstInputValue, CstRootNode};
        let path = home.join(USER_FILE);
        // The file can be a link into a dotfiles folder: the link stays.
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        let old = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => user_template(),
            Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
        };
        let root = CstRootNode::parse(&old, &Default::default())
            .map_err(|err| format!("{} is not valid JSONC: {err}", path.display()))?;
        let not_object = |what: &str| format!("{}: {what} is not an object", path.display());
        let top = root
            .object_value_or_create()
            .ok_or_else(|| not_object("the file"))?;
        for (key, value) in values {
            let mut parts: Vec<&str> = key.split('.').collect();
            let leaf = parts.pop().unwrap_or_default();
            let mut object = top.clone();
            for part in parts {
                object = object
                    .object_value_or_create(part)
                    .ok_or_else(|| not_object(&format!("`{part}`")))?;
            }
            match (object.get(leaf), value) {
                (Some(prop), Some(value)) => {
                    prop.set_value(CstInputValue::String((*value).to_string()));
                }
                (None, Some(value)) => {
                    object.append(leaf, CstInputValue::String((*value).to_string()));
                }
                (Some(prop), None) => prop.remove(),
                (None, None) => {}
            }
        }
        let new = root.to_string();
        if new == old {
            return Ok(());
        }
        crate::scope::AtomicFile::write(&path, new.as_bytes())
            .map_err(|err| format!("cannot write {}: {err}", path.display()))
    }

    /// The settings of this process; `None` before [`Self::init_global`] (tests).
    pub fn global() -> Option<&'static Self> {
        GLOBAL.get()
    }

    /// The value for the environment variable `name`: through the layers when `name`
    /// belongs to a key and the settings are loaded, else the environment alone.
    pub fn var(name: &str) -> Option<String> {
        let env = |n: &str| std::env::var(n).ok();
        match (Self::global(), Self::key_of_env(name)) {
            (Some(settings), Some(key)) => settings.resolve(key, &env).value,
            _ => env(name),
        }
    }

    /// Why a model choice (a flag, `/model` or `/effort`) cannot be used:
    /// the first of `model.provider`, `model.name` and `model.effort` that the managed file
    /// locks to another value. `None` fields are not checked.
    pub fn model_conflict(
        provider: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Option<String> {
        Self::global()?.model_conflict_in(provider, model, effort)
    }

    /// [`Self::model_conflict`] against these settings.
    pub fn model_conflict_in(
        &self,
        provider: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Option<String> {
        [
            ("model.provider", provider),
            ("model.name", model),
            ("model.effort", effort),
        ]
        .into_iter()
        .find_map(|(key, wanted)| self.conflict(key, wanted?))
    }

    /// The keys of this process that the managed file locks (empty before
    /// [`Self::init_global`]).
    pub fn locks() -> Vec<SettingLock> {
        Self::global().map_or_default(Self::managed_locks)
    }

    /// The keys that the managed file of these settings locks.
    pub fn managed_locks(&self) -> Vec<SettingLock> {
        let Some((managed, value)) = self
            .layer(SettingsLayer::Managed)
            .and_then(|m| Some((m, m.value.as_ref()?)))
        else {
            return Vec::new();
        };
        SETTING_KEYS
            .iter()
            .filter_map(|key| {
                Some(SettingLock {
                    key: key.key.to_string(),
                    value: Self::lookup_key(value, key.key)?,
                    reason: format!("locked by managed settings ({})", managed.path.display()),
                })
            })
            .collect()
    }

    /// Why `wanted` cannot be used for `key` in these settings.
    fn conflict(&self, key: &str, wanted: &str) -> Option<String> {
        let managed = self.layer(SettingsLayer::Managed)?;
        let value = Self::lookup_key(managed.value.as_ref()?, key)?;
        (value != wanted.trim()).then(|| {
            format!(
                "`{key}` is locked to `{value}` by managed settings ({})",
                managed.path.display()
            )
        })
    }

    pub fn key_of_env(name: &str) -> Option<&'static SettingKey> {
        SETTING_KEYS.iter().find(|k| k.env == name)
    }

    /// The layers and their files, highest first, with the environment in its place.
    pub fn sources(&self) -> Vec<(SettingsLayer, String, bool)> {
        let mut out: Vec<_> = self
            .files
            .iter()
            .map(|f| (f.layer, f.path.display().to_string(), f.value.is_some()))
            .collect();
        let at = usize::from(self.layer(SettingsLayer::Managed).is_some());
        out.insert(
            at,
            (SettingsLayer::Env, "CONNOR_* variables".to_string(), true),
        );
        out
    }

    /// The value of `key`, its origin, and the values it hides.
    pub fn resolve(
        &self,
        key: &'static SettingKey,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> ResolvedSetting {
        let mut found: Vec<(SettingOrigin, String)> = Vec::new();
        let mut other_provider = Vec::new();
        let provider = (key.key == "model.name")
            .then(|| Self::key_of_env("CONNOR_PROVIDER"))
            .flatten()
            .and_then(|provider| self.resolve(provider, env).value);
        for file in &self.files {
            if let Some(value) = file
                .value
                .as_ref()
                .and_then(|v| Self::lookup_key(v, key.key))
            {
                let origin = SettingOrigin {
                    layer: file.layer,
                    source: file.path.display().to_string(),
                };
                // A model that a file names with its provider belongs to that provider only.
                let own = file
                    .value
                    .as_ref()
                    .filter(|_| provider.is_some() && file.layer != SettingsLayer::Shared)
                    .and_then(|v| Self::lookup_key(v, "model.provider"))
                    .filter(|own| Some(own) != provider.as_ref());
                match own {
                    Some(own) => other_provider.push(IgnoredSetting {
                        origin,
                        value,
                        reason: format!("a model of `{own}`, which is not the provider in use"),
                    }),
                    None => found.push((origin, value)),
                }
            }
        }
        if let Some(value) = env(key.env).filter(|v| !v.trim().is_empty()) {
            let at = usize::from(
                found
                    .first()
                    .is_some_and(|(o, _)| o.layer == SettingsLayer::Managed),
            );
            let origin = SettingOrigin {
                layer: SettingsLayer::Env,
                source: key.env.to_string(),
            };
            found.insert(at, (origin, value));
        }
        let mut resolved = Self::pick(key, found);
        resolved.ignored.extend(other_provider);
        resolved
    }

    /// The first usable value wins; the others are listed with the reason.
    fn pick(key: &'static SettingKey, found: Vec<(SettingOrigin, String)>) -> ResolvedSetting {
        let mut winner: Option<(SettingOrigin, String)> = None;
        let mut ignored = Vec::new();
        for (origin, value) in found {
            let in_repo = matches!(origin.layer, SettingsLayer::Shared | SettingsLayer::Local);
            let reason = if key.user_only && in_repo {
                Some(format!(
                    "a user-level key: set it in {USER_FILE}; a repo file cannot set it"
                ))
            } else if key.personal && origin.layer == SettingsLayer::Shared {
                Some(format!(
                    "a per-machine key: set it in {USER_FILE} or {LOCAL_FILE}, not the committed {SHARED_FILE}"
                ))
            } else {
                winner.as_ref().map(|(w, _)| match w.layer {
                    SettingsLayer::Managed => {
                        format!("locked by managed settings ({})", w.source)
                    }
                    layer => format!("overridden by {} ({})", layer.as_str(), w.source),
                })
            };
            match reason {
                Some(reason) => ignored.push(IgnoredSetting {
                    origin,
                    value,
                    reason,
                }),
                None => winner = Some((origin, value)),
            }
        }
        let (origin, value) = winner.map_or_else(
            || {
                let origin = SettingOrigin {
                    layer: SettingsLayer::Default,
                    source: "built-in".to_string(),
                };
                (origin, None)
            },
            |(origin, value)| (origin, Some(value)),
        );
        ResolvedSetting {
            key,
            value,
            origin,
            ignored,
        }
    }

    /// `connor config show`: one `key = value` line per key. With `origins`, the layers
    /// first, then each value's layer and source, and the values it hides with the reason.
    pub fn report(&self, env: &dyn Fn(&str) -> Option<String>, origins: bool) -> String {
        let mut out = String::new();
        if origins {
            out.push_str("Layers, highest first:\n");
            for (layer, source, present) in self.sources() {
                let missing = if present { "" } else { " (none)" };
                out.push_str(&format!("  {:<8} {source}{missing}\n", layer.as_str()));
            }
            out.push('\n');
        }
        for key in &SETTING_KEYS {
            let resolved = self.resolve(key, env);
            out.push_str(&format!("{} = {}", key.key, resolved.shown()));
            if origins {
                let origin = &resolved.origin;
                out.push_str(&format!("  [{} {}]", origin.layer.as_str(), origin.source));
                for ignored in &resolved.ignored {
                    out.push_str(&format!(
                        "\n  ignored: {} from {} {}: {}",
                        ignored.value,
                        ignored.origin.layer.as_str(),
                        ignored.origin.source,
                        ignored.reason
                    ));
                }
            }
            out.push('\n');
        }
        if origins {
            self.report_pass_keys(&mut out);
        }
        out
    }

    /// `mcp.passKeys` from the managed file, then the user file (a server the managed file
    /// names is locked). The repo files cannot set it: theirs is listed as ignored.
    pub fn mcp_pass_keys(&self) -> McpPassKeys {
        let mut out = McpPassKeys::default();
        for file in &self.files {
            let Some(map) = file
                .value
                .as_ref()
                .and_then(|v| v.get("mcp")?.get("passKeys")?.as_object())
            else {
                continue;
            };
            let origin = SettingOrigin {
                layer: file.layer,
                source: file.path.display().to_string(),
            };
            for (server, names) in map {
                let names: Vec<String> = names.as_array().map_or_default(|a| {
                    a.iter()
                        .filter_map(|n| n.as_str().map(|n| n.trim().to_string()))
                        .filter(|n| !n.is_empty())
                        .collect()
                });
                let reason = match (file.layer, out.servers.get(server)) {
                    (SettingsLayer::Local | SettingsLayer::Shared, _) => Some(format!(
                        "a user-level key: set it in {USER_FILE}; a repo file cannot set it"
                    )),
                    (_, Some((_, w))) => Some(format!("locked by managed settings ({})", w.source)),
                    _ => None,
                };
                match reason {
                    Some(reason) => out.ignored.push(IgnoredSetting {
                        origin: origin.clone(),
                        value: format!("{server}: {}", names.join(", ")),
                        reason,
                    }),
                    None => {
                        out.servers.insert(server.clone(), (names, origin.clone()));
                    }
                }
            }
        }
        out
    }

    /// The `connor config show --origin` lines of `mcp.passKeys`.
    fn report_pass_keys(&self, out: &mut String) {
        let pass = self.mcp_pass_keys();
        if pass.servers.is_empty() {
            out.push_str(&format!("{MCP_PASS_KEYS} = (none)  [default built-in]"));
        }
        for (server, (names, origin)) in &pass.servers {
            out.push_str(&format!(
                "{MCP_PASS_KEYS}.{server} = {}  [{} {}]\n",
                names.join(", "),
                origin.layer.as_str(),
                origin.source
            ));
        }
        if pass.servers.is_empty() {
            out.push('\n');
        }
        for ignored in &pass.ignored {
            out.push_str(&format!(
                "  ignored: {MCP_PASS_KEYS} {} from {} {}: {}\n",
                ignored.value,
                ignored.origin.layer.as_str(),
                ignored.origin.source,
                ignored.reason
            ));
        }
    }

    /// The object at `key` (e.g. `prices`) in each file that sets one, highest first, with
    /// the file. For tables that are not one value, so they have no `CONNOR_*` variable.
    pub fn objects(&self, key: &str) -> Vec<(String, serde_json::Map<String, Value>)> {
        self.files
            .iter()
            .filter_map(|f| {
                let leaf = key
                    .split('.')
                    .try_fold(f.value.as_ref()?, |v, part| v.get(part))?;
                let map = leaf.as_object()?.clone();
                Some((f.path.display().to_string(), map))
            })
            .collect()
    }

    /// `key` in the files only the user or their admin writes (managed, then user), with
    /// the file each value is from. Never a value from a file in the repo.
    pub fn own_values(&self, key: &str) -> Vec<(PathBuf, Value)> {
        [SettingsLayer::Managed, SettingsLayer::User]
            .into_iter()
            .filter_map(|layer| {
                let file = self.layer(layer)?;
                let value = file.value.as_ref()?.get(key)?.clone();
                Some((file.path.clone(), value))
            })
            .collect()
    }

    fn layer(&self, layer: SettingsLayer) -> Option<&LayerFile> {
        self.files.iter().find(|f| f.layer == layer)
    }

    fn read(path: &Path) -> Result<Option<Value>, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
        };
        jsonc_parser::parse_to_serde_value(&text, &Default::default())
            .map_err(|err| format!("{} is not valid JSONC: {err}", path.display()))
    }

    /// The value of `key` at its path or one of its [`ALIASES`].
    fn lookup_key(value: &Value, key: &str) -> Option<String> {
        let aliases = ALIASES.iter().filter(|(k, _)| *k == key).map(|(_, a)| *a);
        std::iter::once(key)
            .chain(aliases)
            .find_map(|path| Self::lookup(value, path))
    }

    /// `a.b` in nested objects, as text; `true` / `false` as `on` / `off`. Empty strings,
    /// `null`, arrays and objects count as unset.
    fn lookup(value: &Value, key: &str) -> Option<String> {
        let leaf = key.split('.').try_fold(value, |v, part| v.get(part))?;
        match leaf {
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            Value::Bool(b) => Some(if *b { "on" } else { "off" }.to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "layers_tests.rs"]
mod tests;
