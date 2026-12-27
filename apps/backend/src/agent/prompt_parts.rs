//! The user's own changes to a thread's system prompt (#728): parts turned off (rule
//! files, rule toggles, component statements, sections of the scope context pack) and
//! files pinned into it.
//!
//! Saved on the thread. A pinned file's text is read once, when it is pinned, so the system
//! prompt (and the prompt cache) changes only when the user changes these settings.

use std::collections::BTreeSet;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use super::thread::ContextItem;
use crate::scope::{PromptWrap, ScopeHelpers};

/// At most this many pinned files per thread.
pub const MAX_PINS: usize = 8;
/// A larger file cannot be pinned (about 4,000 tokens).
pub const MAX_PIN_BYTES: u64 = 16 * 1024;
/// The source of the text before each user message (`prompt.userPrefix`).
pub const MESSAGE_PREFIX: &str = "message prefix";
/// The source of the text after each user message (`prompt.userSuffix`).
pub const MESSAGE_SUFFIX: &str = "message suffix";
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
}

/// A repo file pinned into the system prompt, with its text as it was when pinned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedFile {
    /// Repo-relative path.
    pub path: String,
    pub text: String,
}

impl PromptParts {
    pub fn is_empty(&self) -> bool {
        self.off.is_empty() && self.pins.is_empty()
    }

    /// True when the user may turn the part off: rule files and toggles, the prefix and
    /// suffix, component statements, and the scope pack sections. The instructions, plan
    /// mode, goal, summary and pins are not parts the user turns off here.
    pub fn toggleable(item: &ContextItem) -> bool {
        item.rule || item.pack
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

    /// The source of a pin's part in the context receipt.
    pub fn pin_source(path: &str) -> String {
        format!("pin: {path}")
    }

    /// The pin as the system prompt holds it.
    pub fn pin_text(pin: &PinnedFile) -> String {
        format!(
            "PINNED FILE `{}` (as it was when the user pinned it; read it again with `read_file` for the current text):\n{}",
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
            let path = Self::clean_path(raw)?;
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
        Ok(Self { off, pins })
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

    /// Reads a file to pin: a regular UTF-8 file inside the repo (no symlink out of it), at
    /// most [`MAX_PIN_BYTES`].
    fn read_pin(root: &Path, path: &str) -> Result<String, String> {
        let root = root
            .canonicalize()
            .map_err(|e| format!("cannot read the repo root: {e}"))?;
        let real = root
            .join(path)
            .canonicalize()
            .map_err(|_| format!("`{path}`: no such file"))?;
        if !real.starts_with(&root) {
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
