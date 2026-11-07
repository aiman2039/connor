//! The `.connor.md` file: Markdown prose plus exactly one fenced ```` ```connor ```` block
//! that holds the spec DSL. Only the block is read; all other text is for humans.

use super::SpecError;

/// The info string that marks the spec block.
const INFO: &str = "connor";

/// The one ```` ```connor ```` block of a `.connor.md` text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecBlock {
    /// 1-based line of the opening fence.
    pub fence_line: usize,
    /// 1-based line of the closing fence.
    pub close_line: usize,
    /// The lines between the fences, in order.
    pub body: Vec<String>,
}

impl SpecBlock {
    /// 1-based line in the file of the first body line.
    pub fn first_line(&self) -> usize {
        self.fence_line + 1
    }
}

/// Values for a new `.connor.md` text.
pub struct SpecDocument<'a> {
    /// The `#` heading (component title, else its folder).
    pub title: &'a str,
    /// A prose paragraph under the heading; `None` or blank writes none.
    pub prose: Option<&'a str>,
    /// The spec DSL; written unchanged inside the block.
    pub dsl: &'a str,
}

/// An open fence: its character, length and whether it is the spec block.
struct Fence {
    marker: char,
    len: usize,
    line: usize,
    connor: bool,
}

pub struct SpecMarkdown;

impl SpecMarkdown {
    /// Finds the one ```` ```connor ```` block. Fences follow CommonMark (backticks or
    /// tildes, at most 3 spaces of indent); the spec fence must start at column 1.
    pub fn block(text: &str) -> Result<SpecBlock, SpecError> {
        let mut found: Option<SpecBlock> = None;
        let mut open: Option<Fence> = None;
        for (index, raw) in text.lines().enumerate() {
            let line = index + 1;
            match &open {
                Some(fence) => {
                    if Self::closes(raw, fence) {
                        if fence.connor {
                            let fence_line = fence.line;
                            let body = text
                                .lines()
                                .skip(fence_line)
                                .take(line - fence_line - 1)
                                .map(str::to_string)
                                .collect();
                            if let Some(first) = &found {
                                return Err(Self::error(
                                    fence_line,
                                    format!(
                                        "only one ```connor block is allowed (the first is at line {})",
                                        first.fence_line
                                    ),
                                ));
                            }
                            found = Some(SpecBlock {
                                fence_line,
                                close_line: line,
                                body,
                            });
                        }
                        open = None;
                    }
                }
                None => open = Self::opens(raw, line),
            }
        }
        if let Some(fence) = open.filter(|f| f.connor) {
            return Err(Self::error(
                fence.line,
                "the ```connor block has no closing fence".to_string(),
            ));
        }
        found.ok_or_else(|| {
            Self::error(
                1,
                "no ```connor block; put the spec in a fenced block that starts with ```connor at column 1".to_string(),
            )
        })
    }

    /// A new `.connor.md` text: heading, optional prose, then the block.
    pub fn render(document: &SpecDocument<'_>) -> String {
        let SpecDocument { title, prose, dsl } = document;
        let mut out = format!("# {}\n\n", title.trim());
        if let Some(prose) = prose.map(str::trim).filter(|p| !p.is_empty()) {
            out.push_str(prose);
            out.push_str("\n\n");
        }
        out.push_str("```connor\n");
        out.push_str(dsl);
        if !dsl.is_empty() && !dsl.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("```\n");
        out
    }

    /// An opening fence on `raw`, when it is one.
    fn opens(raw: &str, line: usize) -> Option<Fence> {
        let indent = raw.len() - raw.trim_start_matches(' ').len();
        if indent > 3 {
            return None;
        }
        let rest = &raw[indent..];
        let marker = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let len = rest.chars().take_while(|c| *c == marker).count();
        if len < 3 {
            return None;
        }
        let info = rest[len..].trim();
        if marker == '`' && info.contains('`') {
            return None;
        }
        let connor = indent == 0 && info.split_whitespace().next() == Some(INFO);
        Some(Fence {
            marker,
            len,
            line,
            connor,
        })
    }

    /// True when `raw` closes `fence`: the same character, at least as many, nothing after.
    fn closes(raw: &str, fence: &Fence) -> bool {
        let indent = raw.len() - raw.trim_start_matches(' ').len();
        if indent > 3 {
            return false;
        }
        let rest = &raw[indent..];
        let len = rest.chars().take_while(|c| *c == fence.marker).count();
        len >= fence.len && rest[len..].trim().is_empty()
    }

    fn error(line: usize, message: String) -> SpecError {
        SpecError {
            line,
            column: 1,
            message,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_block_and_its_lines() {
        let text = "# A\n\nProse with `code`.\n\n```rust\n```connor\n```\n\n```connor\ncomponent a\nuses b\n```\n\nTail.\n";
        let block = SpecMarkdown::block(text).unwrap();
        assert_eq!((block.fence_line, block.close_line), (9, 12));
        assert_eq!(block.first_line(), 10);
        assert_eq!(block.body, ["component a", "uses b"]);
    }

    #[test]
    fn none_two_or_unclosed_blocks_are_errors() {
        let none = SpecMarkdown::block("# A\n\n    ```connor\n").unwrap_err();
        assert!(none.message.starts_with("no ```connor block"), "{none:?}");
        let two = SpecMarkdown::block("```connor\n```\n\n~~~~connor x\n~~~~\n").unwrap_err();
        assert_eq!(two.line, 4);
        assert!(
            two.message.starts_with("only one ```connor block"),
            "{two:?}"
        );
        let open = SpecMarkdown::block("a\n```connor\ncomponent a\n").unwrap_err();
        assert_eq!(open.line, 2);
        assert!(open.message.contains("no closing fence"));
    }

    #[test]
    fn render_writes_heading_prose_and_block() {
        let text = SpecMarkdown::render(&SpecDocument {
            title: "CLI",
            prose: Some("Runs things."),
            dsl: "component a",
        });
        assert_eq!(
            text,
            "# CLI\n\nRuns things.\n\n```connor\ncomponent a\n```\n"
        );
        let bare = SpecMarkdown::render(&SpecDocument {
            title: "a",
            prose: None,
            dsl: "component a\n",
        });
        assert_eq!(bare, "# a\n\n```connor\ncomponent a\n```\n");
        assert_eq!(SpecMarkdown::block(&bare).unwrap().body, ["component a"]);
    }
}
