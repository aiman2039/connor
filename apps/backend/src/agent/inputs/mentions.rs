//! `@path` mentions in a user message. Each mention of a readable text file under the
//! thread root is attached to the next message as a `[context]` note (`[file path]` and
//! the content, cut like `read_file`). A mention of a PNG, JPEG, GIF or WebP file attaches
//! the image instead (see [`super::attachments`]). `@@` is a literal `@`.
//!
//! A mention starts with `@` at the start of the text or after whitespace and runs to the
//! next whitespace; trailing punctuation (`.,;:!?)]}'"`) is not part of the path.

use std::path::{Component, Path};

use serde::Serialize;

use super::attachments::{AttachmentHelpers, AttachmentStore, NewImage};
use crate::agent::thread::AgentThread;
use crate::agent::tools::{MAX_READ_LINES, ToolHelpers};

/// Larger files are not read; the note tells the model to use `read_file`.
const MAX_MENTION_BYTES: u64 = 1024 * 1024;
/// Bytes checked for a NUL to find binary files.
const BINARY_SNIFF: usize = 8000;
const TRAILING: &[char] = &['.', ',', ';', ':', '!', '?', ')', ']', '}', '\'', '"'];

/// A message with its mentions found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionText {
    /// The text to send: `@@` became `@`; mentions stay as typed.
    pub message: String,
    /// Mentioned paths in order, each once.
    pub paths: Vec<String>,
}

/// A mention that was not attached, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MentionSkip {
    pub path: String,
    /// `not found`, `a folder`, `outside the repo`, `binary`, `too large`, or a read error.
    pub reason: String,
}

/// What [`MentionHelpers::attach`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MentionReport {
    pub message: String,
    /// Files attached with their content.
    pub attached: Vec<String>,
    /// Image files attached as images.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    pub skipped: Vec<MentionSkip>,
}

impl MentionReport {
    /// `attached: 2 files (a.rs, b.md) · not attached: x.png (binary)`; `None` when no
    /// mention named a file.
    pub fn summary(&self) -> Option<String> {
        let mut parts = Vec::new();
        if !self.attached.is_empty() {
            let n = self.attached.len();
            let files = if n == 1 { "file" } else { "files" };
            parts.push(format!(
                "attached: {n} {files} ({})",
                self.attached.join(", ")
            ));
        }
        if !self.images.is_empty() {
            let n = self.images.len();
            let images = if n == 1 { "image" } else { "images" };
            parts.push(format!(
                "attached: {n} {images} ({})",
                self.images.join(", ")
            ));
        }
        if !self.skipped.is_empty() {
            let skipped: Vec<String> = self
                .skipped
                .iter()
                .map(|s| format!("{} ({})", s.path, s.reason))
                .collect();
            parts.push(format!("not attached: {}", skipped.join(", ")));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

/// Where mentions are read and attached.
pub struct MentionInput<'a> {
    pub thread: &'a mut AgentThread,
    /// The thread's root (its worktree, or the repo).
    pub thread_root: &'a Path,
    pub text: &'a str,
}

/// How one mentioned file is read.
enum FileRead {
    Text { content: String },
    Note { reason: &'static str, size: u64 },
    Skip(String),
}

pub struct MentionHelpers;

impl MentionHelpers {
    /// Finds the mentions and turns `@@` into `@`.
    pub fn parse(text: &str) -> MentionText {
        let mut message = String::with_capacity(text.len());
        let mut paths: Vec<String> = Vec::new();
        let mut chars = text.char_indices().peekable();
        let mut prev: Option<char> = None;
        while let Some((at, c)) = chars.next() {
            if c != '@' {
                message.push(c);
                prev = Some(c);
                continue;
            }
            if chars.peek().is_some_and(|(_, n)| *n == '@') {
                chars.next();
                message.push('@');
                prev = Some('@');
                continue;
            }
            message.push('@');
            if prev.is_none_or(char::is_whitespace)
                && let Some(path) = Self::path_of(Self::token(&text[at + 1..]))
                && !paths.iter().any(|p| p == path)
            {
                paths.push(path.to_string());
            }
            prev = Some('@');
        }
        MentionText { message, paths }
    }

    /// A message that joins a running turn: the text to send, after the text files it names.
    /// An image stays a path in the text.
    pub fn inline(thread_root: &Path, text: &str) -> String {
        let MentionText { message, paths } = Self::parse(text);
        let files = paths
            .iter()
            .filter(|p| !AttachmentHelpers::is_image_path(p));
        let mut parts: Vec<String> = files
            .filter_map(|path| match Self::read(thread_root, path) {
                FileRead::Text { content } => Some(format!("[context] [file {path}]\n{content}")),
                _ => None,
            })
            .collect();
        parts.push(message);
        parts.join("\n\n")
    }

    /// Attaches every mentioned file to the thread's next message.
    pub fn attach(input: MentionInput<'_>) -> MentionReport {
        let MentionInput {
            thread,
            thread_root,
            text,
        } = input;
        let MentionText { message, paths } = Self::parse(text);
        let mut report = MentionReport {
            message,
            ..MentionReport::default()
        };
        for path in paths {
            if AttachmentHelpers::is_image_path(&path) {
                match Self::attach_image(thread, thread_root, &path) {
                    Ok(()) => report.images.push(path),
                    Err(reason) => report.skipped.push(MentionSkip { path, reason }),
                }
                continue;
            }
            match Self::read(thread_root, &path) {
                FileRead::Text { content } => {
                    thread.add_context(&format!("[file {path}]\n{content}"));
                    report.attached.push(path);
                }
                FileRead::Note { reason, size } => {
                    let hint = if reason == "too large" {
                        "; read parts of it with read_file"
                    } else {
                        ""
                    };
                    thread.add_context(&format!(
                        "[file {path}] not attached: {reason} ({size} bytes){hint}"
                    ));
                    report.skipped.push(MentionSkip {
                        path,
                        reason: reason.to_string(),
                    });
                }
                FileRead::Skip(reason) => report.skipped.push(MentionSkip { path, reason }),
            }
        }
        report.skipped.retain(|s| s.reason != "not found");
        report
    }

    /// The text after `@` up to the next whitespace.
    fn token(rest: &str) -> &str {
        rest.split(char::is_whitespace).next().unwrap_or("")
    }

    /// The path in a token without trailing punctuation; `None` when nothing is left.
    fn path_of(token: &str) -> Option<&str> {
        let path = token.trim_end_matches(TRAILING);
        (!path.is_empty() && !path.starts_with('@')).then_some(path)
    }

    /// Saves the mentioned image and adds it to the next message; the error is the skip
    /// reason.
    fn attach_image(thread: &mut AgentThread, root: &Path, rel: &str) -> Result<(), String> {
        let path = Path::new(rel);
        let real = if path.is_absolute() {
            if !path.exists() {
                return Err("not found".to_string());
            }
            path.to_path_buf()
        } else {
            Self::resolve(root, rel)?
        };
        if real.is_dir() {
            return Err("a folder".to_string());
        }
        let bytes = std::fs::read(&real).map_err(|err| format!("cannot read: {err}"))?;
        let name = path.file_name().and_then(|n| n.to_str());
        AttachmentStore::new(root)
            .attach(
                thread,
                &[NewImage {
                    name,
                    bytes: &bytes,
                }],
            )
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// The real path of `rel` under `root`; the error is the skip reason.
    fn resolve(root: &Path, rel: &str) -> Result<std::path::PathBuf, String> {
        let rel_path = Path::new(rel);
        let escapes = rel_path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir));
        if escapes {
            return Err("outside the repo".to_string());
        }
        let real = root
            .join(rel_path)
            .canonicalize()
            .map_err(|_| "not found".to_string())?;
        let inside = root.canonicalize().is_ok_and(|r| real.starts_with(r));
        if !inside {
            return Err("outside the repo".to_string());
        }
        Ok(real)
    }

    fn read(root: &Path, rel: &str) -> FileRead {
        let real = match Self::resolve(root, rel) {
            Ok(real) => real,
            Err(reason) => return FileRead::Skip(reason),
        };
        let meta = match real.metadata() {
            Ok(meta) => meta,
            Err(err) => return FileRead::Skip(err.to_string()),
        };
        if meta.is_dir() {
            return FileRead::Skip("a folder".to_string());
        }
        if meta.len() > MAX_MENTION_BYTES {
            return FileRead::Note {
                reason: "too large",
                size: meta.len(),
            };
        }
        let bytes = match std::fs::read(&real) {
            Ok(bytes) => bytes,
            Err(err) => return FileRead::Skip(format!("cannot read: {err}")),
        };
        let binary = bytes.iter().take(BINARY_SNIFF).any(|b| *b == 0);
        match String::from_utf8(bytes) {
            Ok(text) if !binary => FileRead::Text {
                content: Self::cut(&text),
            },
            _ => FileRead::Note {
                reason: "binary",
                size: meta.len(),
            },
        }
    }

    /// The first `MAX_READ_LINES` lines, then the `read_file` byte cap.
    fn cut(text: &str) -> String {
        let total = text.lines().count();
        if total <= MAX_READ_LINES {
            return ToolHelpers::cap(text.to_string());
        }
        let head: Vec<&str> = text.lines().take(MAX_READ_LINES).collect();
        ToolHelpers::cap(format!(
            "{}\n[truncated: first {MAX_READ_LINES} of {total} lines; use read_file with offset/limit for more]",
            head.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("mentions");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        dir
    }

    #[test]
    fn parses_mentions_and_escapes() {
        let got = MentionHelpers::parse(
            "see @src/a.rs, and @README.md. mail a@b.com @@not and @src/a.rs again @ alone",
        );
        assert_eq!(got.paths, ["src/a.rs", "README.md"]);
        assert_eq!(
            got.message,
            "see @src/a.rs, and @README.md. mail a@b.com @not and @src/a.rs again @ alone"
        );
        let start = MentionHelpers::parse("@x.md\n(@y)");
        assert_eq!(start.paths, ["x.md"]);
        assert_eq!(MentionHelpers::parse("@@@z").message, "@@z");
    }

    #[test]
    fn attaches_text_files_and_notes_binary_and_large_ones() {
        let root = repo();
        std::fs::write(root.join("src/a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(root.join("logo.bin"), [0x89, b'P', 0, 1, 2]).unwrap();
        let big = "x\n".repeat(MAX_READ_LINES + 5);
        std::fs::write(root.join("long.txt"), &big).unwrap();
        let huge = vec![b'a'; MAX_MENTION_BYTES as usize + 1];
        std::fs::write(root.join("huge.txt"), huge).unwrap();
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        let report = MentionHelpers::attach(MentionInput {
            thread: &mut thread,
            thread_root: &root,
            text: "read @src/a.rs @logo.bin @long.txt @huge.txt @src @missing.rs @../x @@lit",
        });
        assert_eq!(report.attached, ["src/a.rs", "long.txt"]);
        let reasons: Vec<(&str, &str)> = report
            .skipped
            .iter()
            .map(|s| (s.path.as_str(), s.reason.as_str()))
            .collect();
        assert_eq!(
            reasons,
            [
                ("logo.bin", "binary"),
                ("huge.txt", "too large"),
                ("src", "a folder"),
                ("../x", "outside the repo"),
            ]
        );
        assert!(report.message.ends_with("@lit"));
        let context = thread.pending_context().unwrap();
        assert!(
            context.starts_with("[file src/a.rs]\nfn a() {}"),
            "{context}"
        );
        assert!(context.contains("[file logo.bin] not attached: binary (5 bytes)"));
        assert!(context.contains("[file huge.txt] not attached: too large"));
        assert!(context.contains(&format!(
            "[truncated: first {MAX_READ_LINES} of {} lines",
            MAX_READ_LINES + 5
        )));
        assert_eq!(
            report.summary().unwrap(),
            "attached: 2 files (src/a.rs, long.txt) · not attached: logo.bin (binary), huge.txt (too large), src (a folder), ../x (outside the repo)"
        );
    }

    #[test]
    fn image_mentions_attach_the_image() {
        let root = repo();
        std::fs::write(
            root.join("shot.png"),
            crate::agent::attachments::tests::png(),
        )
        .unwrap();
        std::fs::write(root.join("fake.png"), "not an image").unwrap();
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        let report = MentionHelpers::attach(MentionInput {
            thread: &mut thread,
            thread_root: &root,
            text: "look at @shot.png and @fake.png",
        });
        assert_eq!(report.images, ["shot.png"]);
        assert_eq!(report.skipped.len(), 1);
        assert!(report.skipped[0].reason.contains("not a PNG"));
        assert_eq!(thread.pending_context(), None);
        let image = match &thread.messages[0].content[0] {
            crate::llm::ContentBlock::Image(image) => image.clone(),
            other => panic!("not an image: {other:?}"),
        };
        assert_eq!(image.name.as_deref(), Some("shot.png"));
        assert!(
            crate::scope::UserState::dir(&root)
                .join(&image.path)
                .is_file()
        );
        assert!(
            report
                .summary()
                .unwrap()
                .starts_with("attached: 1 image (shot.png)")
        );
    }

    #[test]
    fn an_absolute_image_path_attaches_the_image() {
        let root = repo();
        let path = root.join("pasted.png");
        std::fs::write(&path, crate::agent::attachments::tests::png()).unwrap();
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        let text = format!("see @{}", path.display());
        let report = MentionHelpers::attach(MentionInput {
            thread: &mut thread,
            thread_root: &root,
            text: &text,
        });
        assert_eq!(report.images, [path.to_string_lossy().to_string()]);
        assert!(matches!(
            thread.messages[0].content[0],
            crate::llm::ContentBlock::Image(_)
        ));
    }

    #[test]
    fn no_mentions_changes_nothing() {
        let root = repo();
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        let report = MentionHelpers::attach(MentionInput {
            thread: &mut thread,
            thread_root: &root,
            text: "plain text @nothing-here",
        });
        assert_eq!(report.summary(), None);
        assert_eq!(thread.pending_context(), None);
    }
}
