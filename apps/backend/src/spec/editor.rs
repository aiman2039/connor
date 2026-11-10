//! Line-wise edits of `.connor.md` text for `connor check --fix`. Only lines inside the
//! ```` ```connor ```` block change; the prose, the fences, comments, blank lines and the
//! order of all other lines are kept. A text that does not parse is never edited.

use super::markdown::{SpecBlock, SpecMarkdown};
use super::{Spec, SpecParser};
use crate::scope::ScopeHelpers;

/// Edits one `.connor.md` text. Each method returns the new text, or `None` when the
/// text does not parse, the edit does not apply, or the result would not parse.
pub struct SpecEditor;

impl SpecEditor {
    /// Removes `target` from every `uses` line. A line with no entries left is removed.
    pub fn remove_uses(text: &str, folder: &str, target: &str) -> Option<String> {
        let spec = SpecParser::parse(text, folder).ok()?;
        let target = ScopeHelpers::normalize_rel_folder(target);
        let mut lines: Vec<usize> = spec
            .uses
            .iter()
            .filter(|r| r.folder == target)
            .map(|r| r.line)
            .collect();
        lines.dedup();
        let mut out = Lines::split(text);
        // From the bottom up, so earlier line numbers stay valid.
        for line in lines.into_iter().rev() {
            let edited = Self::without_entry(out.get(line)?, &target);
            out.replace(line, edited);
        }
        Self::checked(out.join(), folder, text)
    }

    /// Adds `target` to the last `uses` line, or adds a `uses` line after `component` /
    /// `purpose`. Never adds a folder the spec lists under `never`.
    pub fn add_uses(text: &str, folder: &str, target: &str) -> Option<String> {
        let spec = SpecParser::parse(text, folder).ok()?;
        let block = SpecMarkdown::block(text).ok()?;
        let target = ScopeHelpers::normalize_rel_folder(target);
        if Self::lists(&spec, &target) {
            return None;
        }
        let mut out = Lines::split(text);
        match spec.uses.iter().map(|r| r.line).max() {
            Some(line) => {
                let (content, tail) = Self::split_comment(out.get(line)?);
                let trimmed = content.trim_end();
                let gap = &content[trimmed.len()..];
                let edited = format!("{trimmed}, {target}{gap}{tail}");
                out.replace(line, Some(edited));
            }
            None => out.insert_after(Self::header_end(&out, &block), format!("uses {target}")),
        }
        Self::checked(out.join(), folder, text)
    }

    /// Removes every `allow <code> <target>` line.
    pub fn remove_allow(text: &str, folder: &str, code: &str, target: &str) -> Option<String> {
        let spec = SpecParser::parse(text, folder).ok()?;
        let target = ScopeHelpers::normalize_rel_folder(target);
        let lines: Vec<usize> = spec
            .allows
            .iter()
            .filter(|a| a.code == code && a.target == target)
            .map(|a| a.line)
            .collect();
        let mut out = Lines::split(text);
        for line in lines.into_iter().rev() {
            out.replace(line, None);
        }
        Self::checked(out.join(), folder, text)
    }

    /// Sets `purpose "<text>"`: replaces the `purpose` line (its comment is kept), or adds
    /// one after `component`. `None` when the text does not parse or already says `text`.
    pub fn set_purpose(text: &str, folder: &str, purpose: &str) -> Option<String> {
        SpecParser::parse(text, folder).ok()?;
        let block = SpecMarkdown::block(text).ok()?;
        let quoted = format!(
            "purpose \"{}\"",
            purpose.trim().replace('\\', "\\\\").replace('"', "\\\"")
        );
        let mut out = Lines::split(text);
        let existing = (block.first_line()..block.close_line).find(|line| {
            out.get(*line).is_some_and(|raw| {
                let (content, _) = Self::split_comment(raw);
                !content.starts_with(char::is_whitespace)
                    && content.split_whitespace().next() == Some("purpose")
            })
        });
        match existing {
            Some(line) => {
                let (content, tail) = Self::split_comment(out.get(line)?);
                let gap = &content[content.trim_end().len()..];
                let edited = format!("{quoted}{gap}{tail}");
                out.replace(line, Some(edited));
            }
            None => out.insert_after(Self::header_end(&out, &block), quoted),
        }
        Self::checked(out.join(), folder, text)
    }

    /// Adds `lines` (DSL statements) at the end of the block, before its closing fence.
    pub fn append(text: &str, folder: &str, lines: &[String]) -> Option<String> {
        SpecParser::parse(text, folder).ok()?;
        let block = SpecMarkdown::block(text).ok()?;
        let mut out = Lines::split(text);
        for (offset, line) in lines.iter().enumerate() {
            out.insert_after(block.close_line - 1 + offset, line.clone());
        }
        Self::checked(out.join(), folder, text)
    }

    /// Adds `unverified "<statement>" reason "<reason>"` for each statement the spec does not
    /// state yet (as `holds` or `unverified`). Line breaks in a statement become spaces;
    /// blank ones are skipped. `None` when nothing is new or the text does not parse.
    pub fn add_unverified(
        text: &str,
        folder: &str,
        statements: &[String],
        reason: &str,
    ) -> Option<String> {
        let spec = SpecParser::parse(text, folder).ok()?;
        let mut known: Vec<String> = spec
            .holds
            .iter()
            .map(|h| h.text.clone())
            .chain(spec.unverified.iter().map(|u| u.text.clone()))
            .collect();
        let mut lines = Vec::new();
        for statement in statements {
            let clean = statement.split_whitespace().collect::<Vec<_>>().join(" ");
            if clean.is_empty() || known.contains(&clean) {
                continue;
            }
            lines.push(format!(
                "unverified {} reason {}",
                super::Quote::text(&clean),
                super::Quote::text(reason)
            ));
            known.push(clean);
        }
        (!lines.is_empty()).then(|| Self::append(text, folder, &lines))?
    }

    /// The `allow` written at `line`, as (code, target).
    pub fn allow_at(text: &str, folder: &str, line: usize) -> Option<(String, String)> {
        let spec = SpecParser::parse(text, folder).ok()?;
        spec.allows
            .into_iter()
            .find(|a| a.line == line)
            .map(|a| (a.code, a.target))
    }

    /// True when `target` is in `uses` or `never`.
    fn lists(spec: &Spec, target: &str) -> bool {
        spec.uses
            .iter()
            .chain(&spec.never)
            .any(|r| r.folder == target)
    }

    /// The `uses` line without `target`; `None` when no entry is left.
    fn without_entry(raw: &str, target: &str) -> Option<String> {
        let (content, tail) = Self::split_comment(raw);
        let trimmed = content.trim_end();
        let gap = &content[trimmed.len()..];
        let rest = trimmed.trim_start().strip_prefix("uses")?;
        let kept: Vec<&str> = rest
            .split(',')
            .map(str::trim)
            .filter(|item| SpecParser::folder(item).as_deref() != Some(target))
            .collect();
        (!kept.is_empty()).then(|| format!("uses {}{gap}{tail}", kept.join(", ")))
    }

    /// The last line of the `component` / `purpose` header (1-based), inside the block.
    pub(super) fn header_end(lines: &Lines<'_>, block: &SpecBlock) -> usize {
        lines
            .items
            .iter()
            .enumerate()
            .filter(|(index, _)| (block.first_line()..block.close_line).contains(&(index + 1)))
            .filter(|(_, (raw, _))| {
                let (content, _) = Self::split_comment(raw);
                let keyword = content.split_whitespace().next();
                !content.starts_with(char::is_whitespace)
                    && matches!(keyword, Some("component" | "purpose"))
            })
            .map(|(index, _)| index + 1)
            .max()
            .unwrap_or(block.fence_line)
    }

    /// (text before the comment, the comment) of one line.
    pub(super) fn split_comment(raw: &str) -> (&str, &str) {
        let content = SpecParser::strip_comment(raw);
        (content, &raw[content.len()..])
    }

    /// `edited` when it parses and differs from `original`.
    pub(super) fn checked(edited: String, folder: &str, original: &str) -> Option<String> {
        (edited != original && SpecParser::parse(&edited, folder).is_ok()).then_some(edited)
    }
}

/// A text split into lines; each line keeps its own line ending.
pub(super) struct Lines<'a> {
    /// (line without its ending, line ending).
    pub(super) items: Vec<(String, &'a str)>,
}

impl<'a> Lines<'a> {
    pub(super) fn split(text: &'a str) -> Self {
        let items = text
            .split_inclusive('\n')
            .map(|raw| {
                let body = raw.strip_suffix('\n').unwrap_or(raw);
                let body = body.strip_suffix('\r').unwrap_or(body);
                (body.to_string(), &raw[body.len()..])
            })
            .collect();
        Self { items }
    }

    /// Line `line` (1-based) without its ending.
    pub(super) fn get(&self, line: usize) -> Option<&str> {
        self.items
            .get(line.checked_sub(1)?)
            .map(|(b, _)| b.as_str())
    }

    /// Replaces line `line` (1-based); `None` removes it.
    pub(super) fn replace(&mut self, line: usize, body: Option<String>) {
        let index = line - 1;
        match body {
            Some(body) => self.items[index].0 = body,
            None => {
                self.items.remove(index);
            }
        }
    }

    /// Inserts a line after line `line` (1-based; 0 inserts at the top).
    pub(super) fn insert_after(&mut self, line: usize, body: String) {
        let ending = self
            .items
            .get(line.saturating_sub(1))
            .map_or("\n", |(_, e)| if *e == "\r\n" { "\r\n" } else { "\n" });
        if let Some(previous) = line.checked_sub(1).and_then(|i| self.items.get_mut(i))
            && previous.1.is_empty()
        {
            previous.1 = ending;
        }
        self.items.insert(line, (body, ending));
    }

    pub(super) fn join(&self) -> String {
        let mut out = String::new();
        for (body, ending) in &self.items {
            out.push_str(body);
            out.push_str(ending);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prose that looks like DSL; the editor must never touch it.
    const PROSE: &str = "# A\n\ncomponent z is prose.\nuses q\n\n";
    /// File line of DSL line 0 in [`md`] (DSL line `n` is file line `n + OFFSET`).
    const OFFSET: usize = 6;

    const TEXT: &str = "# A header comment\ncomponent a\npurpose \"A\"   # why\n\nuses b, c,d   # deps\n# keep me\nuses e\nnever x\nallow C0004 f reason \"later\"  # temp\nallow C0001 g reason \"vendored\" until 2027-01-31 issue #5\nflow f\n  a -> b\n";

    fn md(dsl: &str) -> String {
        format!("{PROSE}```connor\n{dsl}```\n\nMore prose.\n")
    }

    #[test]
    fn remove_uses_keeps_comments_and_order() {
        let out = SpecEditor::remove_uses(&md(TEXT), "a", "c").unwrap();
        assert_eq!(
            out,
            md(&TEXT.replace("uses b, c,d   # deps", "uses b, d   # deps"))
        );
        let out = SpecEditor::remove_uses(&md(TEXT), "a", "e").unwrap();
        assert_eq!(out, md(&TEXT.replace("uses e\n", "")));
    }

    #[test]
    fn remove_last_entry_removes_the_line() {
        let text = md("component a\nuses b  # only\n\n# tail\n");
        let out = SpecEditor::remove_uses(&text, "a", "b").unwrap();
        assert_eq!(out, md("component a\n\n# tail\n"));
    }

    #[test]
    fn remove_allow_removes_only_that_line() {
        let text = md(TEXT);
        let out = SpecEditor::remove_allow(&text, "a", "C0004", "f").unwrap();
        assert_eq!(
            out,
            md(&TEXT.replace("allow C0004 f reason \"later\"  # temp\n", ""))
        );
        assert_eq!(
            SpecEditor::allow_at(&text, "a", 10 + OFFSET),
            Some(("C0001".to_string(), "g".to_string()))
        );
        assert_eq!(SpecEditor::allow_at(&text, "a", 9 + OFFSET).unwrap().1, "f");
        assert!(SpecEditor::allow_at(&text, "a", 9).is_none());
        assert!(SpecEditor::remove_allow(&text, "a", "C0004", "zz").is_none());
    }

    #[test]
    fn add_uses_appends_to_the_last_uses_line() {
        let out = SpecEditor::add_uses(&md(TEXT), "a", "h").unwrap();
        assert_eq!(out, md(&TEXT.replace("uses e\n", "uses e, h\n")));
        let out = SpecEditor::add_uses(&md(TEXT), "a", "z").unwrap();
        let out = SpecEditor::add_uses(&out, "a", "y").unwrap();
        assert_eq!(out, md(&TEXT.replace("uses e\n", "uses e, z, y\n")));
    }

    #[test]
    fn add_uses_without_uses_goes_after_the_header() {
        let text = md("# c\ncomponent a\npurpose \"A\"\n\nnever x\n");
        let out = SpecEditor::add_uses(&text, "a", "b").unwrap();
        assert_eq!(
            out,
            md("# c\ncomponent a\npurpose \"A\"\nuses b\n\nnever x\n")
        );
        let out = SpecEditor::add_uses(&md("component a\n"), "a", "b").unwrap();
        assert_eq!(out, md("component a\nuses b\n"));
        let out = SpecEditor::add_uses(&md("component a\r\n"), "a", "b").unwrap();
        assert_eq!(out, md("component a\r\nuses b\r\n"));
    }

    #[test]
    fn set_purpose_replaces_or_adds_the_line() {
        let out = SpecEditor::set_purpose(&md(TEXT), "a", "Says \"hi\"").unwrap();
        assert_eq!(
            out,
            md(&TEXT.replace(
                "purpose \"A\"   # why",
                "purpose \"Says \\\"hi\\\"\"   # why"
            ))
        );
        assert_eq!(
            SpecParser::parse(&out, "a").unwrap().purpose.as_deref(),
            Some("Says \"hi\"")
        );
        assert!(
            SpecEditor::set_purpose(&md(TEXT), "a", "A").is_none(),
            "unchanged"
        );
        let out = SpecEditor::set_purpose(&md("component a\nuses b\n"), "a", "New").unwrap();
        assert_eq!(out, md("component a\npurpose \"New\"\nuses b\n"));
    }

    #[test]
    fn never_and_existing_targets_are_not_added() {
        assert!(SpecEditor::add_uses(&md(TEXT), "a", "x").is_none());
        assert!(SpecEditor::add_uses(&md(TEXT), "a", "b").is_none());
    }

    #[test]
    fn add_unverified_adds_only_new_statements() {
        let text = md("component a\nholds \"x\"\n  by a.t::x\n");
        let out = SpecEditor::add_unverified(
            &text,
            "a",
            &[
                "x".to_string(),
                "y\n z".to_string(),
                " ".to_string(),
                "y z".to_string(),
            ],
            "proposed by model",
        )
        .unwrap();
        assert_eq!(
            out,
            md(
                "component a\nholds \"x\"\n  by a.t::x\nunverified \"y z\" reason \"proposed by model\"\n"
            )
        );
        assert!(SpecEditor::add_unverified(&out, "a", &["y z".to_string()], "r").is_none());
    }

    #[test]
    fn append_goes_before_the_closing_fence() {
        let text = md("component a\nflow f\n  a -> b\n");
        let lines = [
            "unverified \"x\" reason \"r\"".to_string(),
            "uses b".to_string(),
        ];
        let out = SpecEditor::append(&text, "a", &lines).unwrap();
        assert_eq!(
            out,
            md("component a\nflow f\n  a -> b\nunverified \"x\" reason \"r\"\nuses b\n")
        );
    }

    #[test]
    fn unparseable_text_is_never_edited() {
        let text = md("component a\nuses b\nflwo f\n");
        assert!(SpecEditor::remove_uses(&text, "a", "b").is_none());
        assert!(SpecEditor::add_uses(&text, "a", "c").is_none());
        assert!(SpecEditor::remove_allow(&text, "a", "C0004", "b").is_none());
        // Wrong folder: the `component` line does not match.
        assert!(SpecEditor::remove_uses(&md("component a\nuses b\n"), "z", "b").is_none());
        // No block: plain DSL is not a `.connor.md`.
        assert!(SpecEditor::remove_uses("component a\nuses b\n", "a", "b").is_none());
    }
}
