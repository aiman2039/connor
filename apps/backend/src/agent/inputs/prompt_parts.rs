//! The user's own changes to a thread's system prompt (#728): parts turned off (rule
//! files, rule toggles, component statements, sections of the scope context pack), and the
//! lasting context: texts and pinned files of this thread, and the files that `prompt.files`
//! of a `.connor.jsonc` gives to every thread.
//!
//! Saved on the thread. A pinned file's text is read once, when it is pinned, so the system
//! prompt (and the prompt cache) changes only when the user changes these settings. A file of
//! `.connor.jsonc` is read each time.
//!
//! A model of Connor's own loop gets the lasting context in the system prompt; an agent CLI
//! gets it with a message (`acp::client::lasting`).

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::kept::{KeptContext, KeptFor};
use crate::agent::{ContextItem, MEMORY_FILE, MemoryHelpers};
use crate::scope::{PromptWrap, ScopeHelpers};

/// At most this many pinned files, and this many lasting texts, per thread.
pub const MAX_PINS: usize = 8;
/// A larger file cannot be pinned (about 4,000 tokens).
pub const MAX_PIN_BYTES: u64 = 16 * 1024;
/// The source of the text before each user message (`prompt.userPrefix`).
pub const MESSAGE_PREFIX: &str = "message prefix";
/// The source of the text after each user message (`prompt.userSuffix`).
pub const MESSAGE_SUFFIX: &str = "message suffix";
/// How the source of a text starts.
const TEXT: &str = "text: ";
/// At most this many parts turned off.
const MAX_OFF: usize = 128;

/// What the user turned off and pinned in one thread's system prompt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptParts {
    /// Sources (`ContextItem::source`) of the parts left out of the system prompt.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub off: BTreeSet<String>,
    /// Files pinned into the system prompt, in pin order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<PinnedFile>,
    /// Texts of the user that hold for every message of the thread.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<String>,
}

/// Where a piece of lasting context comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LastingFrom {
    /// A text of the user, for this thread.
    Text,
    /// A file pinned in this thread.
    Pin,
    /// A text or file that the user keeps for every thread.
    Kept(KeptFor),
    /// A file of `prompt.files`, for every thread.
    Project,
}

/// One piece of context that holds for every message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lasting {
    pub from: LastingFrom,
    /// Its name in [`PromptParts::off`] and in the context receipt.
    pub source: String,
    /// What the user reads: the text itself, or the file's path.
    pub name: String,
    /// What the model gets, or why it gets nothing.
    pub text: Result<String, String>,
    /// The user turned it off for this thread.
    pub off: bool,
}

impl Lasting {
    pub fn is_file(&self) -> bool {
        !self.source.starts_with(TEXT)
    }
}

/// A file pinned into the system prompt, with its text as it was when pinned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedFile {
    /// Repo-relative path, or the absolute path of a file outside the repo.
    pub path: String,
    pub text: String,
}

impl PromptParts {
    pub fn is_empty(&self) -> bool {
        self.off.is_empty() && self.pins.is_empty() && self.texts.is_empty()
    }

    /// True when the user may turn the part off: rule files and toggles, the prefix and
    /// suffix, component statements, the scope pack sections and the lasting context. The
    /// instructions, plan mode, goal and summary are not parts the user turns off here.
    pub fn toggleable(item: &ContextItem) -> bool {
        item.rule || item.pack || item.pin
    }

    /// `wrap` without the message prefix or suffix the user turned off. The system prefix
    /// and suffix are parts of the system prompt and are left out there.
    pub fn message_wrap(&self, wrap: PromptWrap) -> PromptWrap {
        let keep = |source: &str, text: String| {
            if self.off.contains(source) {
                String::new()
            } else {
                text
            }
        };
        PromptWrap {
            user_prefix: keep(MESSAGE_PREFIX, wrap.user_prefix),
            user_suffix: keep(MESSAGE_SUFFIX, wrap.user_suffix),
            ..wrap
        }
    }

    /// The source of a file that is read each time.
    pub fn file_source(path: &str) -> String {
        format!("file: {path}")
    }

    /// The source of a pin's part in the context receipt.
    pub fn pin_source(path: &str) -> String {
        format!("pin: {path}")
    }

    /// The pin as the system prompt holds it.
    pub fn pin_text(pin: &PinnedFile) -> String {
        format!(
            "PINNED FILE `{}` (as it was when the user pinned it; read the file again for the current text):\n{}",
            pin.path,
            pin.text.trim_end()
        )
    }

    /// The parts after the user's change: `off` as given; `paths` in order, where a path
    /// that is pinned already keeps its text (the prompt does not change) and a new path is
    /// read from `root` now. `Err` names the path or limit that is refused.
    pub fn update(
        &self,
        root: &Path,
        off: BTreeSet<String>,
        paths: &[String],
    ) -> Result<Self, String> {
        if off.len() > MAX_OFF || off.iter().any(|s| s.len() > 512) {
            return Err(format!("at most {MAX_OFF} parts can be turned off"));
        }
        let mut pins: Vec<PinnedFile> = Vec::new();
        for raw in paths {
            let path = Self::pin_path(root, raw)?;
            if pins.iter().any(|p| p.path == path) {
                continue;
            }
            if pins.len() == MAX_PINS {
                return Err(format!("at most {MAX_PINS} files can be pinned"));
            }
            let text = match self.pins.iter().find(|p| p.path == path) {
                Some(kept) => kept.text.clone(),
                None => Self::read_pin(root, &path)?,
            };
            pins.push(PinnedFile { path, text });
        }
        Ok(Self {
            off,
            pins,
            texts: self.texts.clone(),
        })
    }

    /// The source of a text's part: it follows the text, so a changed text is a new part.
    pub fn text_source(text: &str) -> String {
        format!("{TEXT}{}", Self::digest(text))
    }

    /// Short and stable, to see a change.
    pub fn digest(text: &str) -> String {
        let digest = Sha256::digest(text.as_bytes());
        let bytes = digest.iter().take(6);
        let number = bytes.fold(0_u64, |n, b| (n << 8) | u64::from(*b));
        format!("{number:012x}")
    }

    /// Adds a text for every message, or puts it in the place of the one with source `old`;
    /// an empty text removes that one.
    pub fn set_text(&mut self, old: Option<&str>, text: &str) -> Result<(), String> {
        let text = text.trim();
        if text.len() as u64 > MAX_PIN_BYTES {
            return Err(format!(
                "the text is over the limit of {} KB",
                MAX_PIN_BYTES / 1024
            ));
        }
        let at = match old {
            Some(old) => Some(
                self.texts
                    .iter()
                    .position(|t| Self::text_source(t) == old)
                    .ok_or("this text is not there any more")?,
            ),
            None => None,
        };
        let twice = self.texts.iter().position(|t| t == text);
        if twice.is_some() && twice != at {
            return Err("this text is there already".to_string());
        }
        match at {
            Some(at) => {
                let was = self.texts.remove(at);
                if text != was {
                    self.off.remove(&Self::text_source(&was));
                }
                if !text.is_empty() {
                    self.texts.insert(at, text.to_string());
                }
            }
            None if text.is_empty() => return Err("write the text first".to_string()),
            None if self.texts.len() == MAX_PINS => {
                return Err(format!("at most {MAX_PINS} texts for every message"));
            }
            None => self.texts.push(text.to_string()),
        }
        Ok(())
    }

    /// Everything that holds for every message: the thread's texts and pins, what the user
    /// keeps for every thread of the project and of all projects, then the `files` of `.connor.jsonc` that are not pinned, read from `root` now.
    pub fn lasting(&self, root: &Path, files: &[String]) -> Vec<Lasting> {
        let part = |from, source: String, name: &str, text| Lasting {
            from,
            off: self.off.contains(&source),
            source,
            name: name.to_string(),
            text,
        };
        let say = |from, text: &String| {
            let sent = format!("THE USER SAYS, for every message of this thread:\n{text}");
            part(from, Self::text_source(text), text, Ok(sent))
        };
        let texts = self.texts.iter().map(|text| say(LastingFrom::Text, text));
        let pins = self.pins.iter().map(|pin| {
            let source = Self::pin_source(&pin.path);
            part(LastingFrom::Pin, source, &pin.path, Ok(Self::pin_text(pin)))
        });
        let mut all: Vec<Lasting> = texts.chain(pins).collect();
        for kept in [KeptFor::Project, KeptFor::Everywhere] {
            let from = LastingFrom::Kept(kept);
            let context = match KeptContext::load(root, kept) {
                Ok(context) => context,
                Err(err) => {
                    let name = "context.json";
                    all.push(part(from, format!("{name} {kept:?}"), name, Err(err)));
                    continue;
                }
            };
            // What the thread has already goes along once.
            for text in &context.texts {
                if !all.iter().any(|p| p.source == Self::text_source(text)) {
                    all.push(say(from, text));
                }
            }
            for path in &context.files {
                if !all.iter().any(|p| p.is_file() && p.name == *path) {
                    let text = Self::pin_path(root, path).and_then(|real| {
                        let text = Self::read_pin(&Self::file_root(root, &real), &real)?;
                        Ok(format!("FILE OF THE USER `{path}`:\n{}", text.trim_end()))
                    });
                    all.push(part(from, Self::file_source(path), path, text));
                }
            }
        }
        for raw in files {
            let path = Self::clean_path(raw);
            let name = path.as_deref().unwrap_or(raw);
            if all.iter().any(|p| p.name == name && p.is_file()) {
                continue;
            }
            let count = all.iter().filter(|p| p.from == LastingFrom::Project);
            let text = if count.count() >= MAX_PINS {
                Err(format!("at most {MAX_PINS} files"))
            } else {
                path.clone().and_then(|path| {
                    let text = Self::read_pin(&Self::file_root(root, &path), &path)?;
                    Ok(format!("PROJECT FILE `{path}`:\n{}", text.trim_end()))
                })
            };
            let source = Self::file_source(name);
            all.push(part(LastingFrom::Project, source, name, text));
        }
        // The repo's memory file holds for every thread of the repo, as `.connor.jsonc`
        // `prompt.files` do; an agent CLI reads no rules by itself, so it goes with them.
        let source = Self::file_source(MEMORY_FILE);
        if !all.iter().any(|p| p.source == source)
            && let Some(text) = MemoryHelpers::read(root).transpose()
        {
            let sent = text.map(|text| {
                format!(
                    "REPO MEMORY (`{MEMORY_FILE}`, `connor memory add`):\n{}",
                    text.trim_end()
                )
            });
            all.push(part(LastingFrom::Project, source, MEMORY_FILE, sent));
        }
        all
    }

    /// Where a repo-relative file is read: the memory file comes from the checkout that owns
    /// the worktree, also when the user or `prompt.files` names it.
    fn file_root(root: &Path, path: &str) -> PathBuf {
        if path == MEMORY_FILE {
            MemoryHelpers::home(root)
        } else {
            root.to_path_buf()
        }
    }

    /// Why the model does not get the repo's memory file, for a notice; `None` when it gets
    /// it, there is none, or the user turned it off.
    pub(crate) fn memory_refused(&self, root: &Path) -> Option<String> {
        if self.off.contains(&Self::file_source(MEMORY_FILE)) {
            return None;
        }
        let why = MemoryHelpers::read(root).err()?;
        Some(format!("the repo memory is not used: {why}"))
    }

    /// The path of a file the user pins: repo-relative inside the repo; `/…`, `~/…` and
    /// `../…` may name a file outside it, kept as its absolute real path. Only the user
    /// pins, so a repo cannot reach these files (`prompt.files` stays inside the repo).
    pub(super) fn pin_path(root: &Path, raw: &str) -> Result<String, String> {
        let raw = raw.trim();
        if !Self::names_outside(raw) {
            return Self::clean_path(raw);
        }
        let real = Self::expand(root, raw)
            .canonicalize()
            .map_err(|_| format!("`{raw}`: no such file"))?;
        let inside = root
            .canonicalize()
            .ok()
            .and_then(|root| real.strip_prefix(root).map(Path::to_path_buf).ok());
        if let Some(inside) = inside {
            return Self::clean_path(&inside.to_string_lossy());
        }
        // The typed name counts too: a link must not hide what it names.
        if Self::private(&real) || Self::private(Path::new(raw)) {
            return Err(format!("`{raw}`: a secret or git path cannot be pinned"));
        }
        Ok(real.to_string_lossy().to_string())
    }

    /// True for a path that is not repo-relative: `/…`, `~…` or `..…`.
    pub fn names_outside(raw: &str) -> bool {
        Path::new(raw).is_absolute()
            || raw == "~"
            || raw.starts_with("~/")
            || raw == ".."
            || raw.starts_with("../")
    }

    /// `raw` as a path of the file system: `~` is the home folder, the rest starts at `root`.
    pub fn expand(root: &Path, raw: &str) -> PathBuf {
        let home = || std::env::home_dir().filter(|_| raw == "~" || raw.starts_with("~/"));
        match home() {
            Some(home) => home.join(raw[1..].trim_start_matches('/')),
            None => root.join(raw),
        }
    }

    fn private(path: &Path) -> bool {
        path.components().any(|c| {
            let name = c.as_os_str().to_string_lossy();
            name == ".git" || name == ".ssh" || name == ".gnupg" || ScopeHelpers::secret_name(&name)
        })
    }

    /// A repo-relative path with `/` separators; refuses absolute paths, `..`, `.git` and
    /// secret files.
    fn clean_path(raw: &str) -> Result<String, String> {
        let raw = raw.trim().trim_start_matches("./");
        let mut parts = Vec::new();
        for component in Path::new(raw).components() {
            match component {
                Component::Normal(name) => parts.push(name.to_string_lossy().to_string()),
                Component::CurDir => {}
                _ => return Err(format!("`{raw}`: not a path inside the repo")),
            }
        }
        if parts.is_empty() {
            return Err("an empty path cannot be pinned".to_string());
        }
        if parts
            .iter()
            .any(|p| p == ".git" || ScopeHelpers::secret_name(p))
        {
            return Err(format!("`{raw}`: a secret or git path cannot be pinned"));
        }
        Ok(parts.join("/"))
    }

    /// Reads a file to pin: a regular UTF-8 file, at most [`MAX_PIN_BYTES`]. A repo-relative
    /// path must stay inside the repo (no symlink out of it).
    pub(in crate::agent) fn read_pin(root: &Path, path: &str) -> Result<String, String> {
        let root = root
            .canonicalize()
            .map_err(|e| format!("cannot read the repo root: {e}"))?;
        let real = root
            .join(path)
            .canonicalize()
            .map_err(|_| format!("`{path}`: no such file"))?;
        if !Path::new(path).is_absolute() && !real.starts_with(&root) {
            return Err(format!("`{path}`: points outside the repo"));
        }
        let meta = std::fs::metadata(&real).map_err(|e| format!("`{path}`: {e}"))?;
        if !meta.is_file() {
            return Err(format!("`{path}`: not a file"));
        }
        if meta.len() > MAX_PIN_BYTES {
            return Err(format!(
                "`{path}`: {} KB, over the pin limit of {} KB",
                meta.len().div_ceil(1024),
                MAX_PIN_BYTES / 1024
            ));
        }
        std::fs::read_to_string(&real).map_err(|_| format!("`{path}`: not a text file"))
    }
}

#[cfg(test)]
#[path = "prompt_parts_test.rs"]
mod tests;
