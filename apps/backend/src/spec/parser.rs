use std::collections::BTreeSet;

use super::markdown::SpecMarkdown;
use super::{Endpoint, Flow, FlowStep, FolderRef, Spec, SpecAllow, SpecError};
use crate::scope::ScopeHelpers;

/// Parses spec DSL text. Collects every error instead of stopping at the first.
pub struct SpecParser {
    /// 1-based file line of the first DSL line (the `.connor.md` block offset).
    first_line: usize,
    /// 1-based file line of the `component` statement.
    component_line: usize,
    errors: Vec<SpecError>,
    component: Option<String>,
    purpose: Option<String>,
    uses: Vec<FolderRef>,
    never: Vec<FolderRef>,
    allows: Vec<SpecAllow>,
    flows: Vec<Flow>,
    /// `acyclic on|off`: the value and its line.
    acyclic: Option<(bool, usize)>,
}

impl SpecParser {
    /// Parses a `.connor.md` text: the DSL in its one ```` ```connor ```` block. Lines in the
    /// spec and in errors are lines of the whole file. `folder` is the repo-relative folder
    /// that holds the file; `component` must match it.
    pub fn parse(text: &str, folder: &str) -> Result<Spec, Vec<SpecError>> {
        let block = SpecMarkdown::block(text).map_err(|error| vec![error])?;
        Self::parse_lines(
            block.body.iter().map(String::as_str),
            block.first_line(),
            folder,
        )
    }

    /// Parses plain DSL text (no Markdown); lines start at 1.
    pub fn parse_dsl(text: &str, folder: &str) -> Result<Spec, Vec<SpecError>> {
        Self::parse_lines(text.lines(), 1, folder)
    }

    fn parse_lines<'a>(
        lines: impl Iterator<Item = &'a str>,
        first_line: usize,
        folder: &str,
    ) -> Result<Spec, Vec<SpecError>> {
        let mut parser = Self {
            first_line,
            component_line: first_line,
            errors: Vec::new(),
            component: None,
            purpose: None,
            uses: Vec::new(),
            never: Vec::new(),
            allows: Vec::new(),
            flows: Vec::new(),
            acyclic: None,
        };
        for (index, raw) in lines.enumerate() {
            parser.line(first_line + index, raw);
        }
        parser.finish(&ScopeHelpers::normalize_rel_folder(folder))
    }

    fn line(&mut self, line: usize, raw: &str) {
        let content = Self::strip_comment(raw);
        if content.trim().is_empty() {
            return;
        }
        let indent = content.len() - content.trim_start().len();
        let text = content.trim();
        if indent > 0 {
            self.flow_line(line, indent + 1, text);
            return;
        }
        let (keyword, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let rest = rest.trim();
        let rest_col = indent + keyword.len() + 2;
        if self.component.is_none() && keyword != "component" {
            self.error(line, 1, "the first statement must be `component <folder>`");
            return;
        }
        match keyword {
            "component" if self.component.is_some() => self.error(line, 1, "`component` appears twice"),
            "component" => match Self::folder(rest) {
                Some(folder) => {
                    self.component = Some(folder);
                    self.component_line = line;
                }
                None => self.error(line, rest_col, "expected a folder after `component`"),
            },
            "purpose" => match Self::quoted(rest) {
                Some((text, tail)) if tail.trim().is_empty() => self.purpose = Some(text),
                _ => self.error(line, rest_col, "expected `purpose \"<text>\"`"),
            },
            "uses" => {
                let refs = self.folder_list(line, rest_col, rest);
                self.uses.extend(refs);
            }
            "never" => {
                let (direct, list) = match rest.strip_prefix("direct ") {
                    Some(list) => (true, list.trim()),
                    None => (false, rest),
                };
                let refs = self.folder_list(line, rest_col, list);
                self.never
                    .extend(refs.into_iter().map(|r| FolderRef { direct, ..r }));
            }
            "allow" => self.allow(line, rest_col, rest),
            "acyclic" => match rest {
                "on" => self.acyclic = Some((true, line)),
                "off" => self.acyclic = Some((false, line)),
                _ => self.error(line, rest_col, "expected `acyclic on` or `acyclic off`"),
            },
            "flow" => match rest.split_whitespace().collect::<Vec<_>>().as_slice() {
                [name] if Self::is_name(name) => self.flows.push(Flow {
                    name: (*name).to_string(),
                    line,
                    steps: Vec::new(),
                    emits: Vec::new(),
                }),
                _ => self.error(line, rest_col, "expected `flow <name>` (letters, digits, `_`, `-`)"),
            },
            other => self.error(
                line,
                1,
                &format!("unknown keyword `{other}`; expected component, purpose, uses, never, allow, acyclic, or flow"),
            ),
        }
    }

    /// An indented line: a step `<endpoint> -> <endpoint>` or `emits <event>`.
    fn flow_line(&mut self, line: usize, column: usize, text: &str) {
        let Some(flow) = self.flows.last_mut() else {
            self.error(line, column, "indented line outside a `flow`");
            return;
        };
        if let Some(event) = text.strip_prefix("emits ") {
            let event = event.trim();
            if Self::is_name(event) {
                flow.emits.push(event.to_string());
            } else {
                self.error(line, column + 6, "expected `emits <event>`");
            }
            return;
        }
        match text.split_once("->") {
            Some((from, to)) => match (Self::endpoint(from), Self::endpoint(to)) {
                (Some(from), Some(to)) => flow.steps.push(FlowStep { from, to, line }),
                _ => self.error(
                    line,
                    column,
                    "expected `<folder>[.<symbol>] -> <folder>[.<symbol>]`",
                ),
            },
            None => self.error(
                line,
                column,
                "expected a step `<from> -> <to>` or `emits <event>`",
            ),
        }
    }

    fn allow(&mut self, line: usize, column: usize, rest: &str) {
        let mut parts = rest.splitn(3, char::is_whitespace);
        let (code, target, tail) = (
            parts.next(),
            parts.next(),
            parts.next().unwrap_or("").trim(),
        );
        let valid_code = code.is_some_and(|c| {
            c.len() == 5 && c.starts_with('C') && c[1..].chars().all(|d| d.is_ascii_digit())
        });
        let reason = tail
            .strip_prefix("reason")
            .and_then(|r| Self::quoted(r.trim()));
        match (valid_code, target.and_then(Self::folder), reason) {
            (true, Some(target), Some((reason, tail))) if tail.trim().is_empty() && !reason.trim().is_empty() => {
                self.allows.push(SpecAllow {
                    code: code.unwrap_or_default().to_string(),
                    target,
                    reason,
                    line,
                });
            }
            _ => self.error(line, column, "expected `allow <code> <target> reason \"<why>\"` (e.g. allow C0004 db/users reason \"migration\")"),
        }
    }

    fn folder_list(&mut self, line: usize, column: usize, rest: &str) -> Vec<FolderRef> {
        let mut refs = Vec::new();
        for item in rest.split(',') {
            let Some(folder) = Self::folder(item.trim()) else {
                self.error(line, column, "expected a comma-separated list of folders");
                return Vec::new();
            };
            refs.push(FolderRef {
                folder,
                line,
                direct: false,
            });
        }
        refs
    }

    fn finish(mut self, folder: &str) -> Result<Spec, Vec<SpecError>> {
        let Some(component) = self.component.clone() else {
            self.error(self.first_line, 1, "missing `component <folder>`");
            return Err(self.errors);
        };
        if component != folder {
            self.error(
                self.component_line,
                1,
                &format!("`component {component}` does not match the file's folder `{folder}`"),
            );
        }
        for r in self.uses.iter().chain(&self.never) {
            if r.folder == component {
                self.errors.push(SpecError {
                    line: r.line,
                    column: 1,
                    message: format!("`{}` is the component itself", r.folder),
                });
            }
        }
        let uses: BTreeSet<&str> = self.uses.iter().map(|r| r.folder.as_str()).collect();
        let clashes: Vec<SpecError> = self
            .never
            .iter()
            .filter(|r| uses.contains(r.folder.as_str()))
            .map(|r| SpecError {
                line: r.line,
                column: 1,
                message: format!("`{}` is in both `uses` and `never`", r.folder),
            })
            .collect();
        self.errors.extend(clashes);
        if let Some((_, line)) = self.acyclic
            && component != "."
        {
            self.error(line, 1, "`acyclic` is only valid in the root component");
        }
        let mut names = BTreeSet::new();
        let duplicates: Vec<SpecError> = self
            .flows
            .iter()
            .filter(|f| !names.insert(f.name.clone()))
            .map(|f| SpecError {
                line: f.line,
                column: 1,
                message: format!("flow `{}` is defined twice", f.name),
            })
            .collect();
        self.errors.extend(duplicates);
        if self.errors.is_empty() {
            Ok(Spec {
                component,
                purpose: self.purpose,
                uses: self.uses,
                never: self.never,
                allows: self.allows,
                flows: self.flows,
                acyclic: self.acyclic.is_none_or(|(on, _)| on),
            })
        } else {
            self.errors.sort_by_key(|e| (e.line, e.column));
            Err(self.errors)
        }
    }

    fn error(&mut self, line: usize, column: usize, message: &str) {
        self.errors.push(SpecError {
            line,
            column,
            message: message.to_string(),
        });
    }

    /// Text before a `#` that is not inside quotes.
    pub(super) fn strip_comment(raw: &str) -> &str {
        let mut in_quotes = false;
        let mut escaped = false;
        for (i, c) in raw.char_indices() {
            match c {
                '\\' if in_quotes => escaped = !escaped,
                '"' if !escaped => in_quotes = !in_quotes,
                '#' if !in_quotes => return &raw[..i],
                _ => escaped = false,
            }
            if c != '\\' {
                escaped = false;
            }
        }
        raw
    }

    /// A `"…"` string (with `\"` and `\\`) and the text after it.
    fn quoted(text: &str) -> Option<(String, &str)> {
        let body = text.strip_prefix('"')?;
        let mut out = String::new();
        let mut chars = body.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => out.push(chars.next()?.1),
                '"' => return Some((out, &body[i + 1..])),
                other => out.push(other),
            }
        }
        None
    }

    /// A repo-relative folder: `.` or `a/b-c_d` segments of letters, digits, `.`, `_`, `-`.
    pub(super) fn folder(text: &str) -> Option<String> {
        // Empty text would normalize to `.` (the root); it is never a folder here.
        if text.trim().is_empty() {
            return None;
        }
        let folder = ScopeHelpers::normalize_rel_folder(text);
        let ok = folder == "."
            || folder.split('/').all(|seg| {
                !seg.is_empty()
                    && seg != "."
                    && seg != ".."
                    && seg
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            });
        ok.then_some(folder)
    }

    /// True when `text` is a valid `uses` / `never` / `allow` target.
    pub fn folder_is_valid(text: &str) -> bool {
        Self::folder(text).is_some()
    }

    /// `folder` or `folder.symbol`; the symbol is after the last `.` of the last segment.
    fn endpoint(text: &str) -> Option<Endpoint> {
        let text = text.trim();
        let last_slash = text.rfind('/').map_or(0, |i| i + 1);
        let (folder, symbol) = match text[last_slash..].rfind('.') {
            Some(dot) if text != "." => {
                let dot = last_slash + dot;
                let folder = if dot == 0 { "." } else { &text[..dot] };
                (folder, Some(&text[dot + 1..]))
            }
            _ => (text, None),
        };
        let symbol = match symbol {
            Some(s) if Self::is_name(s) => Some(s.to_string()),
            Some(_) => return None,
            None => None,
        };
        Some(Endpoint {
            folder: Self::folder(folder)?,
            symbol,
        })
    }

    fn is_name(text: &str) -> bool {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"# CLI component
component apps/cli
purpose "connor check and \"chat\""   # trailing comment
uses apps/backend, apps/backend/src/check
never apps/frontend
allow C0004 apps/backend/src/llm reason "migration until v2"
flow check
  apps/cli.execute -> apps/backend/src/check.run
  apps/backend/src/check -> apps/backend/src/scip
  emits report
flow chat
  .main -> apps/cli
"#;

    #[test]
    fn parses_the_full_grammar() {
        let spec = SpecParser::parse_dsl(FULL, "apps/cli").unwrap();
        assert_eq!(spec.component, "apps/cli");
        assert_eq!(spec.purpose.as_deref(), Some("connor check and \"chat\""));
        let uses: Vec<&str> = spec.uses.iter().map(|r| r.folder.as_str()).collect();
        assert_eq!(uses, ["apps/backend", "apps/backend/src/check"]);
        assert_eq!(spec.never[0].folder, "apps/frontend");
        assert_eq!(spec.allows[0].code, "C0004");
        assert_eq!(spec.allows[0].reason, "migration until v2");
        let check = &spec.flows[0];
        assert_eq!((check.name.as_str(), check.line), ("check", 7));
        assert_eq!(
            check.steps[0].from,
            Endpoint {
                folder: "apps/cli".to_string(),
                symbol: Some("execute".to_string())
            }
        );
        assert_eq!(
            check.steps[1].to,
            Endpoint {
                folder: "apps/backend/src/scip".to_string(),
                symbol: None
            }
        );
        assert_eq!(check.emits, ["report"]);
        assert_eq!(
            spec.flows[1].steps[0].from,
            Endpoint {
                folder: ".".to_string(),
                symbol: Some("main".to_string())
            }
        );
    }

    #[test]
    fn errors_have_lines_and_are_all_reported() {
        let text =
            "component a\nuses b,\nflwo x\n  a -> b\nallow C04 b reason \"r\"\npurpose unquoted\n";
        let errors = SpecParser::parse_dsl(text, "a").unwrap_err();
        let lines: Vec<usize> = errors.iter().map(|e| e.line).collect();
        assert_eq!(lines, [2, 3, 4, 5, 6], "{errors:?}");
        assert!(errors[1].message.contains("unknown keyword `flwo`"));
        assert!(errors[2].message.contains("outside a `flow`"));
    }

    #[test]
    fn validation_errors() {
        let errors =
            SpecParser::parse_dsl("component a\nuses b, a\nnever b\nflow f\nflow f\n", "x")
                .unwrap_err();
        let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "`component a` does not match the file's folder `x`",
                "`a` is the component itself",
                "`b` is in both `uses` and `never`",
                "flow `f` is defined twice",
            ]
        );
    }

    #[test]
    fn acyclic_is_root_only_and_on_by_default() {
        assert!(SpecParser::parse_dsl("component .\n", ".").unwrap().acyclic);
        assert!(
            !SpecParser::parse_dsl("component .\nacyclic off\n", ".")
                .unwrap()
                .acyclic
        );
        assert!(
            SpecParser::parse_dsl("component .\nacyclic on\n", ".")
                .unwrap()
                .acyclic
        );
        let errors = SpecParser::parse_dsl("component a\nacyclic off\n", "a").unwrap_err();
        assert_eq!(
            errors[0].message,
            "`acyclic` is only valid in the root component"
        );
        let errors = SpecParser::parse_dsl("component .\nacyclic maybe\n", ".").unwrap_err();
        assert_eq!(errors[0].message, "expected `acyclic on` or `acyclic off`");
    }

    #[test]
    fn never_direct_marks_each_folder_and_a_plain_list_is_unchanged() {
        let spec = SpecParser::parse_dsl("component a\nnever direct b, c\nnever d\n", "a").unwrap();
        let never: Vec<(&str, bool)> = spec
            .never
            .iter()
            .map(|r| (r.folder.as_str(), r.direct))
            .collect();
        assert_eq!(never, [("b", true), ("c", true), ("d", false)]);
        // A folder named `direct` stays a folder; only `direct <list>` is the opt-out.
        let spec = SpecParser::parse_dsl("component a\nnever direct, b\n", "a").unwrap();
        assert_eq!(spec.never[0].folder, "direct");
        assert!(!spec.never[0].direct);
        assert!(SpecParser::parse_dsl("component a\nnever direct\n", "a").is_ok());
    }

    #[test]
    fn markdown_lines_are_file_lines() {
        let text =
            "# A\n\nWhy `a` exists.\n\n```connor\n# comment\ncomponent a\nuses b\nflwo x\n```\n";
        let errors = SpecParser::parse(text, "a").unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].line, 9);
        let spec = SpecParser::parse(&text.replace("flwo x\n", ""), "a").unwrap();
        assert_eq!(spec.uses[0].line, 8);
        let wrong = SpecParser::parse(&text.replace("flwo x\n", ""), "z").unwrap_err();
        assert_eq!(wrong[0].line, 7);
        let none = SpecParser::parse("component a\n", "a").unwrap_err();
        assert!(none[0].message.starts_with("no ```connor block"));
    }

    #[test]
    fn component_must_come_first_and_folders_are_safe() {
        assert!(SpecParser::parse_dsl("uses a\ncomponent b\n", "b").is_err());
        assert!(SpecParser::parse_dsl("", ".").is_err());
        let errors = SpecParser::parse_dsl("component .\nuses ../outside\n", ".").unwrap_err();
        assert!(
            errors[0]
                .message
                .contains("comma-separated list of folders")
        );
        assert!(SpecParser::parse_dsl("component .\nuses a/b-c_d.e\n", ".").is_ok());
    }
}
