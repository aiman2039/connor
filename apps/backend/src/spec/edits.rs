//! The rule edits the chart proposes for one `.connor.md` (`POST /api/spec/propose`).
//! Each edit changes only lines inside the ```` ```connor ```` block; comments, blank
//! lines and the order of all other lines are kept. A text that does not parse, an edit
//! that does not apply, or a result that does not parse gives `None`.

use serde::Deserialize;

use super::editor::{Lines, SpecEditor};
use super::markdown::{SpecBlock, SpecMarkdown};
use super::{Quote, Spec, SpecParser};
use crate::scope::ScopeHelpers;

/// One rule edit of a component's spec.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SpecEdit {
    AddUses {
        target: String,
    },
    RemoveUses {
        target: String,
    },
    /// `never <target>` on a line of its own.
    AddNever {
        target: String,
    },
    RemoveNever {
        target: String,
    },
    /// `layer <name>`; `None` removes the line.
    SetLayer {
        layer: Option<String>,
    },
    AddTag {
        tag: String,
    },
    RemoveTag {
        tag: String,
    },
    AddExpose {
        name: String,
    },
    RemoveExpose {
        name: String,
    },
    /// `effects none` for an empty list, else `effects a, b`.
    SetEffects {
        effects: Vec<String>,
    },
    /// `allow <code> <target> reason "<reason>" [until <date>]`.
    AddAllow {
        code: String,
        target: String,
        reason: String,
        #[serde(default)]
        #[cfg_attr(test, ts(optional))]
        until: Option<String>,
    },
    RemoveAllow {
        code: String,
        target: String,
    },
    /// `holds "<text>"` (and its `by` lines) becomes `unverified "<text>" reason "<reason>"`.
    ToUnverified {
        text: String,
        reason: String,
    },
    /// `unverified "<text>"` becomes `holds "<text>"` with one `by` line per test.
    ToHolds {
        text: String,
        by: Vec<String>,
    },
}

/// A word list after a keyword: `uses a, b`, `tag ui, core`.
#[derive(Clone, Copy)]
struct ListLine {
    keyword: &'static str,
}

impl SpecEdit {
    /// The edited text, or `None` when the edit does not apply.
    pub fn apply(&self, text: &str, folder: &str) -> Option<String> {
        let spec = SpecParser::parse(text, folder).ok()?;
        match self {
            Self::AddUses { target } => SpecEditor::add_uses(text, folder, target),
            Self::RemoveUses { target } => SpecEditor::remove_uses(text, folder, target),
            Self::AddNever { target } => Self::add_never(text, folder, &spec, target),
            Self::RemoveNever { target } => {
                let target = ScopeHelpers::normalize_rel_folder(target);
                let lines: Vec<usize> = spec
                    .never
                    .iter()
                    .filter(|r| r.folder == target)
                    .map(|r| r.line)
                    .collect();
                Self::remove_items(text, folder, &lines, |item| {
                    SpecParser::folder(item).as_deref() == Some(target.as_str())
                })
            }
            Self::SetLayer { layer } => {
                let line = layer.as_ref().map(|name| format!("layer {name}"));
                Self::set_line(text, folder, "layer", line)
            }
            Self::AddTag { tag } => {
                let known = spec.tags.iter().any(|t| &t.name == tag);
                Self::add_item(text, folder, ListLine { keyword: "tag" }, tag, known)
            }
            Self::RemoveTag { tag } => {
                let lines: Vec<usize> = spec
                    .tags
                    .iter()
                    .filter(|t| &t.name == tag)
                    .map(|t| t.line)
                    .collect();
                Self::remove_items(text, folder, &lines, |item| item == tag)
            }
            Self::AddExpose { name } => {
                let known = spec.expose.iter().any(|e| &e.name == name);
                Self::add_item(text, folder, ListLine { keyword: "expose" }, name, known)
            }
            Self::RemoveExpose { name } => {
                let lines: Vec<usize> = spec
                    .expose
                    .iter()
                    .filter(|e| &e.name == name)
                    .map(|e| e.line)
                    .collect();
                Self::remove_items(text, folder, &lines, |item| item == name)
            }
            Self::SetEffects { effects } => {
                let list = if effects.is_empty() {
                    "none".to_string()
                } else {
                    effects.join(", ")
                };
                // Keeps `transitive` (#687): only the list changes.
                let mode = match &spec.packages.effects {
                    Some(e) if e.transitive => "transitive ",
                    _ => "",
                };
                Self::set_line(
                    text,
                    folder,
                    "effects",
                    Some(format!("effects {mode}{list}")),
                )
            }
            Self::AddAllow {
                code,
                target,
                reason,
                until,
            } => {
                let until = until
                    .as_ref()
                    .map(|d| format!(" until {d}"))
                    .unwrap_or_default();
                let line = format!(
                    "allow {code} {target} reason {}{until}",
                    Quote::text(reason)
                );
                SpecEditor::append(text, folder, &[line])
            }
            Self::RemoveAllow { code, target } => {
                SpecEditor::remove_allow(text, folder, code, target)
            }
            Self::ToUnverified {
                text: statement,
                reason,
            } => {
                let holds = spec.holds.iter().find(|h| &h.text == statement)?;
                let by: Vec<usize> = holds.by.iter().map(|b| b.line).collect();
                let line = format!(
                    "unverified {} reason {}",
                    Quote::text(statement),
                    Quote::text(reason)
                );
                Self::replace_statement(text, folder, holds.line, &by, &[line])
            }
            Self::ToHolds {
                text: statement,
                by,
            } => {
                if by.is_empty() {
                    return None;
                }
                let unverified = spec.unverified.iter().find(|u| &u.text == statement)?;
                let mut lines = vec![format!("holds {}", Quote::text(statement))];
                lines.extend(by.iter().map(|test| format!("  by {test}")));
                Self::replace_statement(text, folder, unverified.line, &[], &lines)
            }
        }
    }

    /// `never <target>` on a new line after the last `never` line (else the header). Never
    /// a folder the spec already lists under `never` or `uses`.
    fn add_never(text: &str, folder: &str, spec: &Spec, target: &str) -> Option<String> {
        let target = ScopeHelpers::normalize_rel_folder(target);
        if spec
            .never
            .iter()
            .chain(&spec.uses)
            .any(|r| r.folder == target)
        {
            return None;
        }
        let block = SpecMarkdown::block(text).ok()?;
        let mut out = Lines::split(text);
        let after = Self::keyword_lines(&out, &block, "never")
            .last()
            .copied()
            .unwrap_or_else(|| SpecEditor::header_end(&out, &block));
        out.insert_after(after, format!("never {target}"));
        SpecEditor::checked(out.join(), folder, text)
    }

    /// Adds `item` to the last `keyword` line, or a new `keyword item` line after the header.
    fn add_item(
        text: &str,
        folder: &str,
        list: ListLine,
        item: &str,
        known: bool,
    ) -> Option<String> {
        if known || item.trim().is_empty() {
            return None;
        }
        let block = SpecMarkdown::block(text).ok()?;
        let mut out = Lines::split(text);
        match Self::keyword_lines(&out, &block, list.keyword).last() {
            Some(&line) => {
                let (content, tail) = SpecEditor::split_comment(out.get(line)?);
                let trimmed = content.trim_end();
                let gap = &content[trimmed.len()..];
                let edited = format!("{trimmed}, {item}{gap}{tail}");
                out.replace(line, Some(edited));
            }
            None => out.insert_after(
                SpecEditor::header_end(&out, &block),
                format!("{} {item}", list.keyword),
            ),
        }
        SpecEditor::checked(out.join(), folder, text)
    }

    /// Removes the entries that `matches` from `lines`; a line with none left is removed.
    /// The keyword (and `never direct`) and the comment stay.
    fn remove_items(
        text: &str,
        folder: &str,
        lines: &[usize],
        matches: impl Fn(&str) -> bool,
    ) -> Option<String> {
        let mut lines = lines.to_vec();
        lines.sort_unstable();
        lines.dedup();
        let mut out = Lines::split(text);
        for line in lines.into_iter().rev() {
            let (content, tail) = SpecEditor::split_comment(out.get(line)?);
            let trimmed = content.trim_end();
            let gap = &content[trimmed.len()..];
            let (keyword, rest) = trimmed.split_once(char::is_whitespace)?;
            let (prefix, list) = match rest.trim_start().strip_prefix("direct ") {
                Some(list) if keyword == "never" => (format!("{keyword} direct"), list),
                _ => (keyword.to_string(), rest),
            };
            let kept: Vec<&str> = list
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty() && !matches(item))
                .collect();
            let edited =
                (!kept.is_empty()).then(|| format!("{prefix} {}{gap}{tail}", kept.join(", ")));
            out.replace(line, edited);
        }
        SpecEditor::checked(out.join(), folder, text)
    }

    /// Replaces the first `keyword` line (its comment is kept) and removes any other, or
    /// adds the line after the header; `None` removes every `keyword` line.
    fn set_line(text: &str, folder: &str, keyword: &str, line: Option<String>) -> Option<String> {
        let block = SpecMarkdown::block(text).ok()?;
        let mut out = Lines::split(text);
        let found = Self::keyword_lines(&out, &block, keyword);
        for &at in found.iter().skip(usize::from(line.is_some())).rev() {
            out.replace(at, None);
        }
        match (line, found.first()) {
            (Some(body), Some(&at)) => {
                let (content, tail) = SpecEditor::split_comment(out.get(at)?);
                let gap = &content[content.trim_end().len()..];
                let edited = format!("{body}{gap}{tail}");
                out.replace(at, Some(edited));
            }
            (Some(body), None) => out.insert_after(SpecEditor::header_end(&out, &block), body),
            (None, _) => {}
        }
        SpecEditor::checked(out.join(), folder, text)
    }

    /// Replaces the statement at `line` and its `by` lines with `lines`.
    fn replace_statement(
        text: &str,
        folder: &str,
        line: usize,
        by: &[usize],
        lines: &[String],
    ) -> Option<String> {
        let mut out = Lines::split(text);
        for &at in by.iter().rev() {
            out.replace(at, None);
        }
        let (content, tail) = SpecEditor::split_comment(out.get(line)?);
        let gap = &content[content.trim_end().len()..];
        let (first, rest) = lines.split_first()?;
        out.replace(line, Some(format!("{first}{gap}{tail}")));
        for (offset, extra) in rest.iter().enumerate() {
            out.insert_after(line + offset, extra.clone());
        }
        SpecEditor::checked(out.join(), folder, text)
    }

    /// Lines (1-based) of the block that start with `keyword` at column 1. `never effect`
    /// lines are not `never` lines.
    fn keyword_lines(out: &Lines<'_>, block: &SpecBlock, keyword: &str) -> Vec<usize> {
        (block.first_line()..block.close_line)
            .filter(|&line| {
                out.get(line).is_some_and(|raw| {
                    let (content, _) = SpecEditor::split_comment(raw);
                    let mut words = content.split_whitespace();
                    !content.starts_with(char::is_whitespace)
                        && words.next() == Some(keyword)
                        && !(keyword == "never"
                            && matches!(
                                (words.next(), words.next()),
                                (Some("effect"), _) | (Some("transitive"), Some("effect"))
                            ))
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DSL: &str = "component a\npurpose \"A\"\nlayer domain  # band\ntag core\nexpose run, Config\neffects fs\nuses b, c\nnever x, y  # keep out\nnever effect net\nholds \"it works\"\n  by a.tests::works\nunverified \"it is fast\" reason \"no bench\"\n# tail\n";

    fn md(dsl: &str) -> String {
        format!("# A\n\nProse.\n\n```connor\n{dsl}```\n\nMore prose.\n")
    }

    fn apply(edit: SpecEdit) -> Option<String> {
        edit.apply(&md(DSL), "a")
    }

    fn after(old: &str, new: &str) -> String {
        assert!(DSL.contains(old), "{old}");
        md(&DSL.replacen(old, new, 1))
    }

    #[test]
    fn never_is_added_on_its_own_line_and_removed_from_its_list() {
        let out = apply(SpecEdit::AddNever { target: "z".into() }).unwrap();
        assert_eq!(
            out,
            after(
                "never x, y  # keep out\n",
                "never x, y  # keep out\nnever z\n"
            )
        );
        assert!(
            apply(SpecEdit::AddNever { target: "b".into() }).is_none(),
            "used"
        );
        assert!(
            apply(SpecEdit::AddNever { target: "x".into() }).is_none(),
            "already never"
        );
        let out = apply(SpecEdit::RemoveNever { target: "x".into() }).unwrap();
        assert_eq!(out, after("never x, y  # keep out", "never y  # keep out"));
        let text = md("component a\nnever direct p, q\n");
        let out = SpecEdit::RemoveNever { target: "q".into() }
            .apply(&text, "a")
            .unwrap();
        assert_eq!(out, md("component a\nnever direct p\n"));
    }

    #[test]
    fn layer_is_set_in_place_added_or_removed() {
        let out = apply(SpecEdit::SetLayer {
            layer: Some("infra".into()),
        })
        .unwrap();
        assert_eq!(out, after("layer domain  # band", "layer infra  # band"));
        let out = apply(SpecEdit::SetLayer { layer: None }).unwrap();
        assert_eq!(out, after("layer domain  # band\n", ""));
        let out = SpecEdit::SetLayer {
            layer: Some("app".into()),
        }
        .apply(&md("component a\nuses b\n"), "a")
        .unwrap();
        assert_eq!(out, md("component a\nlayer app\nuses b\n"));
        assert!(
            apply(SpecEdit::SetLayer {
                layer: Some("domain".into())
            })
            .is_none(),
            "unchanged"
        );
    }

    #[test]
    fn tags_and_expose_are_lists() {
        let out = apply(SpecEdit::AddTag { tag: "ui".into() }).unwrap();
        assert_eq!(out, after("tag core\n", "tag core, ui\n"));
        assert!(apply(SpecEdit::AddTag { tag: "core".into() }).is_none());
        let out = apply(SpecEdit::RemoveTag { tag: "core".into() }).unwrap();
        assert_eq!(out, after("tag core\n", ""));
        let out = apply(SpecEdit::AddExpose {
            name: "Report".into(),
        })
        .unwrap();
        assert_eq!(
            out,
            after("expose run, Config\n", "expose run, Config, Report\n")
        );
        let out = apply(SpecEdit::RemoveExpose { name: "run".into() }).unwrap();
        assert_eq!(out, after("expose run, Config\n", "expose Config\n"));
        let out = SpecEdit::AddExpose { name: "go".into() }
            .apply(&md("component a\n"), "a")
            .unwrap();
        assert_eq!(out, md("component a\nexpose go\n"));
    }

    #[test]
    fn effects_are_set() {
        let out = apply(SpecEdit::SetEffects { effects: vec![] }).unwrap();
        assert_eq!(out, after("effects fs\n", "effects none\n"));
        let out = apply(SpecEdit::SetEffects {
            effects: vec!["fs".into(), "process".into()],
        })
        .unwrap();
        assert_eq!(out, after("effects fs\n", "effects fs, process\n"));
    }

    #[test]
    fn allow_is_added_with_reason_and_until() {
        let edit = SpecEdit::AddAllow {
            code: "C0004".into(),
            target: "d".into(),
            reason: "moving \"soon\"".into(),
            until: Some("2027-01-31".into()),
        };
        let out = apply(edit).unwrap();
        assert_eq!(
            out,
            after(
                "# tail\n",
                "# tail\nallow C0004 d reason \"moving \\\"soon\\\"\" until 2027-01-31\n"
            )
        );
        let out = SpecEdit::RemoveAllow {
            code: "C0004".into(),
            target: "d".into(),
        }
        .apply(&out, "a")
        .unwrap();
        assert_eq!(out, md(DSL));
    }

    #[test]
    fn statements_turn_into_each_other() {
        let out = apply(SpecEdit::ToUnverified {
            text: "it works".into(),
            reason: "flaky".into(),
        })
        .unwrap();
        assert_eq!(
            out,
            after(
                "holds \"it works\"\n  by a.tests::works\n",
                "unverified \"it works\" reason \"flaky\"\n"
            )
        );
        let back = SpecEdit::ToHolds {
            text: "it works".into(),
            by: vec!["a.tests::works".into()],
        }
        .apply(&out, "a")
        .unwrap();
        assert_eq!(back, md(DSL));
        assert!(
            apply(SpecEdit::ToHolds {
                text: "it is fast".into(),
                by: vec![]
            })
            .is_none(),
            "needs a test"
        );
        assert!(
            apply(SpecEdit::ToUnverified {
                text: "nope".into(),
                reason: "r".into()
            })
            .is_none()
        );
    }

    #[test]
    fn edits_parse_from_json() {
        let edit: SpecEdit = serde_json::from_str(
            r#"{"kind":"add_allow","code":"C0004","target":"d","reason":"r"}"#,
        )
        .unwrap();
        assert_eq!(
            edit,
            SpecEdit::AddAllow {
                code: "C0004".into(),
                target: "d".into(),
                reason: "r".into(),
                until: None
            }
        );
        let edit: SpecEdit = serde_json::from_str(r#"{"kind":"set_layer","layer":null}"#).unwrap();
        assert_eq!(edit, SpecEdit::SetLayer { layer: None });
    }
}
