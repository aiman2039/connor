//! A Rust package's public surface (#645): what the index of a package that depends on it
//! can see. When an edit leaves it unchanged, the dependents' cached indexes stay valid.
//!
//! The surface is the package's source with the bodies of plain functions left out, plus
//! the SCIP symbol information (symbol, kind, name, signature, docs) of its non-local
//! symbols. So a body-only edit keeps it; anything else changes it: a signature, a type, a
//! `use` or re-export, a `const` or `static` value, a macro, an `impl`, a doc comment, or a
//! private item. A body is left out only when the index marks it as a function's and it
//! holds no `impl` or macro definition (those reach outside the body); a `const fn` keeps
//! its body (a dependent's types can evaluate it). Any doubt keeps the text, so the
//! dependents re-index.

use std::collections::BTreeMap;

use crate::scope::ScopeHelpers;

/// SCIP `SymbolRole::Definition`.
const DEFINITION: i32 = 1;

pub(super) struct RustSurface;

impl RustSurface {
    /// The surface hash of a package's index `part`. `texts` holds the package's own `.rs`
    /// files as rust-analyzer read them; a file the index has no document for counts whole.
    pub(super) fn hash(part: &scip::types::Index, texts: &BTreeMap<String, String>) -> String {
        let docs: BTreeMap<&str, &scip::types::Document> = part
            .documents
            .iter()
            .map(|d| (d.relative_path.as_str(), d))
            .collect();
        let mut material = "rust-surface-v1\n".to_string();
        for (path, text) in texts {
            material.push_str(&format!("== {path}\n"));
            match docs.get(path.as_str()) {
                Some(doc) => material.push_str(&Self::without_bodies(text, doc)),
                None => material.push_str(text),
            }
        }
        for doc in docs.values() {
            material.push_str(&format!("## {}\n", doc.relative_path));
            for info in doc
                .symbols
                .iter()
                .filter(|s| !s.symbol.starts_with("local "))
            {
                let signature = info
                    .signature_documentation
                    .as_ref()
                    .map_or("", |d| d.text.as_str());
                material.push_str(&format!(
                    "{}\u{1f}{:?}\u{1f}{}\u{1f}{}\u{1f}{signature}\u{1f}{:?}\u{1f}{:?}\n",
                    info.symbol,
                    info.kind,
                    info.display_name,
                    info.enclosing_symbol,
                    info.documentation,
                    info.relationships
                        .iter()
                        .map(|r| (&r.symbol, r.is_implementation, r.is_type_definition))
                        .collect::<Vec<_>>(),
                ));
            }
        }
        ScopeHelpers::sha256_hex(&material)
    }

    /// `text` with each function body the index of `doc` marks replaced by `{}`.
    fn without_bodies(text: &str, doc: &scip::types::Document) -> String {
        if doc.position_encoding.value()
            != scip::types::PositionEncoding::UTF8CodeUnitOffsetFromLineStart as i32
        {
            return text.to_string();
        }
        let starts: Vec<usize> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let offset = |line: i32, col: i32| -> Option<usize> {
            let at = starts.get(usize::try_from(line).ok()?)? + usize::try_from(col).ok()?;
            (at <= text.len() && text.is_char_boundary(at)).then_some(at)
        };
        let mut bodies: Vec<(usize, usize)> = doc
            .occurrences
            .iter()
            .filter(|o| o.symbol_roles & DEFINITION != 0 && o.symbol.ends_with(")."))
            .filter(|o| !o.symbol.starts_with("local "))
            .filter_map(|o| {
                let name_end = match o.range.as_slice() {
                    [line, _, end] => offset(*line, *end)?,
                    [_, _, line, end] => offset(*line, *end)?,
                    _ => return None,
                };
                let (start, end) = match o.enclosing_range.as_slice() {
                    [line, a, b] => (offset(*line, *a)?, offset(*line, *b)?),
                    [l1, a, l2, b] => (offset(*l1, *a)?, offset(*l2, *b)?),
                    _ => return None,
                };
                Self::body(text, start, name_end, end)
            })
            .collect();
        bodies.sort_unstable();
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for (start, end) in bodies {
            if start < at {
                continue; // inside a body already left out
            }
            out.push_str(&text[at..start]);
            out.push_str("{}");
            at = end;
        }
        out.push_str(&text[at..]);
        out
    }

    /// The body of the function item `text[start..end]` whose name ends at `name_end`, when
    /// it is safe to leave out: the item reads `… fn <name>(…) … { … }` with balanced braces,
    /// is not a `const fn`, and its body holds no `impl` or macro definition.
    fn body(text: &str, start: usize, name_end: usize, end: usize) -> Option<(usize, usize)> {
        if !(start < name_end && name_end <= end) {
            return None;
        }
        let head = &text[start..name_end];
        let before_name = head.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
        if !before_name.trim_end().ends_with("fn") || Self::has_word(head, "const") {
            return None;
        }
        let mut depth = 0i32;
        let mut open = None;
        for (i, c) in text[name_end..end].char_indices() {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                '{' if depth == 0 => {
                    open = Some(name_end + i);
                    break;
                }
                ';' if depth == 0 => return None,
                _ => {}
            }
        }
        let open = open?;
        let body = &text[open..end];
        let mut braces = 0i32;
        for (i, c) in body.char_indices() {
            match c {
                '{' => braces += 1,
                '}' => {
                    braces -= 1;
                    if braces == 0 && i + 1 != body.len() {
                        return None;
                    }
                }
                _ => {}
            }
        }
        let leaks = ["impl", "macro_rules", "macro"]
            .iter()
            .any(|word| Self::has_word(body, word));
        (braces == 0 && body.ends_with('}') && !leaks).then_some((open, end))
    }

    fn has_word(text: &str, word: &str) -> bool {
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        text.match_indices(word).any(|(i, _)| {
            !text[..i].chars().next_back().is_some_and(ident)
                && !text[i + word.len()..].chars().next().is_some_and(ident)
        })
    }
}

#[cfg(test)]
#[path = "rust_surface_test.rs"]
mod tests;
