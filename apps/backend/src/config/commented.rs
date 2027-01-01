//! JSONC files of the user that Connor makes, with a comment for each key, and keeps current:
//! `~/.connor/settings.jsonc` and the `context.json` files.

use std::collections::BTreeMap;
use std::path::Path;

/// What Connor writes in such a file.
#[derive(Clone, Copy, Debug)]
pub struct CommentedFile {
    /// The lines above the `{` of a new file.
    pub header: &'static str,
    /// Every key, and the comment lines above it.
    pub keys: &'static [(&'static str, &'static [&'static str])],
    /// Comment lines of earlier versions, by key: an update replaces them.
    pub old: &'static [(&'static str, &'static str)],
    /// The value of a key that the file does not have; only `[]` for now. With `None` the
    /// key is there as a comment only.
    pub empty: Option<EmptyValue>,
    /// Keys whose value, when the file does not have them, is `""` instead of `[]`.
    pub strings: &'static [&'static str],
}

/// See [`CommentedFile::empty`].
#[derive(Clone, Copy, Debug)]
pub enum EmptyValue {
    List,
}

impl CommentedFile {
    /// A new file.
    pub fn template(&self) -> String {
        let empty = format!("{}{{\n}}\n", self.header);
        self.updated(&empty).unwrap_or(empty)
    }

    /// Brings the comments of the file at `path` up to date; makes the file when it is
    /// missing. Only lines that Connor wrote are replaced: values and the user's own
    /// comments stay. A file that is not a valid JSONC object is left alone. True when it
    /// changed the file.
    pub fn update(&self, path: &Path) -> std::io::Result<bool> {
        // The file can be a link into a dotfiles folder: the link stays.
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let text = match std::fs::read_to_string(&real) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return self.create(path),
            Err(err) => return Err(err),
        };
        let Some(new) = self.updated(&text) else {
            return Ok(false);
        };
        crate::scope::AtomicFile::write(&real, new.as_bytes())?;
        Ok(true)
    }

    /// Never changes a file that exists.
    pub(super) fn create(&self, path: &Path) -> std::io::Result<bool> {
        use std::io::Write as _;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        match std::fs::File::create_new(path) {
            Ok(mut file) => file.write_all(self.template().as_bytes()).map(|()| true),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// `text` with the [`Self::empty`] value for each key it does not have. `None` when it is
    /// not a JSONC object.
    fn with_keys(&self, text: &str) -> Option<String> {
        use jsonc_parser::cst::{CstInputValue, CstRootNode};
        let Some(EmptyValue::List) = self.empty else {
            return Some(text.to_string());
        };
        let root = CstRootNode::parse(text, &Default::default()).ok()?;
        let top = root.object_value()?;
        for (key, _) in self.keys {
            if top.get(key).is_none() {
                let empty = if self.strings.contains(key) {
                    CstInputValue::String(String::new())
                } else {
                    CstInputValue::Array(Vec::new())
                };
                top.append(key, empty);
            }
        }
        Some(root.to_string())
    }

    /// `text` with the current comment lines of every key. A key whose lines are all there
    /// stays as it is. Else its Connor lines go, and the current ones are put above the
    /// key's value, or where its comment was, or before the closing `}`. A key that is not
    /// there gets its [`Self::empty`] value. `None` when there is nothing to change, the text
    /// is not a JSONC object, or a value would change.
    pub fn updated(&self, text: &str) -> Option<String> {
        use jsonc_parser::common::Ranged as _;
        use jsonc_parser::{CollectOptions, CommentCollectionStrategy};
        let value = |text: &str| {
            jsonc_parser::parse_to_serde_value(text, &Default::default())
                .ok()
                .flatten()
        };
        let keyed = self.with_keys(text)?;
        let added = keyed != text;
        let text = keyed.as_str();
        let old_value = value(text)?;
        let collect = CollectOptions {
            comments: CommentCollectionStrategy::Separate,
            tokens: false,
        };
        let parsed = jsonc_parser::parse_to_ast(text, &collect, &Default::default()).ok()?;
        let Some(jsonc_parser::ast::Value::Object(top)) = parsed.value else {
            return None;
        };
        // The start of the line of `at`, when only spaces are before it.
        let line_start = |at: usize| {
            let start = text[..at].rfind('\n').map_or(0, |newline| newline + 1);
            text[start..at].trim().is_empty().then_some(start)
        };
        // The `//` lines of the top-level object itself: line start to (line end, comment).
        let mut comments: BTreeMap<usize, (usize, &str)> = BTreeMap::new();
        for comment in parsed.comments.iter().flat_map(|map| map.values()) {
            for comment in comment.iter() {
                let range = comment.range();
                let inside = |outer: &jsonc_parser::common::Range| {
                    outer.start < range.start && range.end < outer.end
                };
                if comment.kind() != jsonc_parser::ast::CommentKind::Line
                    || !inside(&top.range)
                    || top.properties.iter().any(|prop| inside(&prop.range))
                {
                    continue;
                }
                if let Some(start) = line_start(range.start) {
                    let end = text[range.end..]
                        .find('\n')
                        .map_or(text.len(), |newline| range.end + newline + 1);
                    comments.insert(start, (end, text[range.start..range.end].trim_end()));
                }
            }
        }
        let connor_line = |key: &str, line: &str| {
            self.keys
                .iter()
                .any(|(k, lines)| *k == key && lines.iter().any(|own| own.trim() == line))
                || self.old.contains(&(key, line))
        };
        let close = top.range.end - 1;
        // (from, to, new text), and per place in the order of the template.
        let mut edits: Vec<(usize, usize, String)> = Vec::new();
        for &(key, lines) in self.keys {
            let found: Vec<&str> = comments.values().map(|(_, line)| *line).collect();
            if found
                .windows(lines.len())
                .any(|found| found.iter().zip(lines).all(|(a, b)| *a == b.trim()))
            {
                continue;
            }
            let stale: Vec<(usize, usize)> = comments
                .iter()
                .filter(|(_, (_, line))| connor_line(key, line))
                .map(|(start, (end, _))| (*start, *end))
                .collect();
            let above_value = top
                .properties
                .iter()
                .find(|prop| prop.name.as_str() == key)
                .and_then(|prop| line_start(prop.range.start))
                .map(|mut at| {
                    // The user's own comment stays next to the value.
                    while let Some((start, (_, line))) = comments.range(..at).next_back()
                        && comments[start].0 == at
                        && !self.keys.iter().any(|(k, _)| connor_line(k, line))
                    {
                        at = *start;
                    }
                    at
                });
            let users_comment = || {
                let named = format!("\"{key}\"");
                comments
                    .iter()
                    .find(|(_, (_, line))| {
                        line.trim_start_matches('/')
                            .trim_start()
                            .starts_with(&named)
                    })
                    .map(|(start, _)| *start)
            };
            let at = above_value
                .or_else(|| stale.first().map(|(start, _)| *start))
                .or_else(users_comment)
                .unwrap_or(close);
            edits.push((at, at, format!("{}\n", lines.join("\n"))));
            edits.extend(
                stale
                    .into_iter()
                    .map(|(from, to)| (from, to, String::new())),
            );
        }
        if edits.is_empty() {
            return added.then(|| text.to_string());
        }
        // Stable: at one place the new lines keep their order and go before a removal.
        edits.sort_by_key(|(from, to, _)| (*from, *to));
        let mut new = String::new();
        let mut done = 0;
        for (from, to, lines) in edits {
            new.push_str(&text[done..from]);
            if !lines.is_empty() && !new.is_empty() && !new.ends_with('\n') {
                new.push('\n');
            }
            new.push_str(&lines);
            done = to;
        }
        new.push_str(&text[done..]);
        (value(&new)? == old_value).then_some(new)
    }
}
