//! A write that changes the test behind a `holds` statement is a spec change: the agent's
//! write gate asks for approval and names the statement. Adding tests needs nothing.

use std::path::Path;

use crate::scope::ScopeHelpers;
use crate::spec::{EvidenceTest, SPEC_FILE, SpecParser};

pub struct EvidenceGuard;

impl EvidenceGuard {
    /// The statements whose evidence test the write of `new` over `old` changes or
    /// removes (its body or attributes). `rel` is the repo-relative file.
    pub fn changed_statements(
        workspace_root: &Path,
        rel: &str,
        old: &str,
        new: &str,
    ) -> Vec<String> {
        let dir = rel.rsplit_once('/').map_or(".", |(d, _)| d);
        let mut out: Vec<String> = Vec::new();
        for folder in ScopeHelpers::folder_chain(dir) {
            let path = workspace_root.join(&folder).join(SPEC_FILE);
            let Some(spec) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| SpecParser::parse(&text, &folder).ok())
            else {
                continue;
            };
            for holds in &spec.holds {
                let changed = holds.by.iter().any(|evidence| match &evidence.test {
                    EvidenceTest::Symbol { endpoint } | EvidenceTest::Kani { endpoint } => {
                        let inside = rel.starts_with(&format!("{}/", endpoint.folder))
                            || endpoint.folder == ".";
                        let name = endpoint
                            .symbol
                            .as_deref()
                            .and_then(|s| s.rsplit("::").next())
                            .unwrap_or_default();
                        inside
                            && rel.ends_with(".rs")
                            && Self::functions(old, name) != Self::functions(new, name)
                    }
                    EvidenceTest::Titled { file, title } => {
                        file == rel && Self::call(old, title) != Self::call(new, title)
                    }
                });
                if changed && !out.contains(&holds.text) {
                    out.push(holds.text.clone());
                }
            }
        }
        out
    }

    /// The text of every function named `name`, with the attributes above it.
    fn functions(source: &str, name: &str) -> Vec<String> {
        let mut parser = tree_sitter::Parser::new();
        if parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .is_err()
        {
            return Vec::new();
        }
        let Some(tree) = parser.parse(source, None) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut stack = vec![tree.root_node()];
        while let Some(node) = stack.pop() {
            let named = node.kind() == "function_item"
                && node
                    .child_by_field_name("name")
                    .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                    == Some(name);
            if named {
                let mut start = node.start_byte();
                let mut prev = node.prev_sibling();
                while let Some(p) = prev.filter(|p| p.kind() == "attribute_item") {
                    start = p.start_byte();
                    prev = p.prev_sibling();
                }
                out.push(source[start..node.end_byte()].to_string());
            }
            let mut cursor = node.walk();
            stack.extend(node.children(&mut cursor));
        }
        out.sort();
        out
    }

    /// The text of the `it` / `test` call titled `title`, from its title to its closing
    /// parenthesis; `None` when there is none.
    fn call(source: &str, title: &str) -> Option<String> {
        for quote in ['"', '\'', '`'] {
            let needle = format!(
                "{quote}{}{quote}",
                title.replace(quote, &format!("\\{quote}"))
            );
            let Some(at) = source.find(&needle) else {
                continue;
            };
            let mut depth = 1usize;
            for (offset, c) in source[at..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(source[at..at + offset].to_string());
                        }
                    }
                    _ => {}
                }
            }
            return Some(source[at..].to_string());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_or_removed_evidence_test_names_its_statement() {
        let dir = crate::scope::TestRepo::new("evidence-guard");
        std::fs::create_dir_all(dir.join("a/src")).unwrap();
        std::fs::write(
            dir.join("a/.connor.md"),
            "```connor\ncomponent a\nholds \"Adds one\"\n  by a.tests::adds_one\nholds \"Shows\"\n  by a/web/x.test.ts \"shows it\"\n```\n",
        )
        .unwrap();
        let old = "mod tests {\n    #[test]\n    fn adds_one() {\n        assert_eq!(1 + 1, 2);\n    }\n}\n";
        let weaker = old.replace("assert_eq!(1 + 1, 2);", "");
        let ignored = old.replace("#[test]", "#[test]\n    #[ignore]");
        let added = format!("{old}\n#[test]\nfn another() {{}}\n");
        let changed = |rel: &str, old: &str, new: &str| {
            EvidenceGuard::changed_statements(&dir, rel, old, new)
        };
        assert_eq!(changed("a/src/lib.rs", old, &weaker), ["Adds one"]);
        assert_eq!(changed("a/src/lib.rs", old, &ignored), ["Adds one"]);
        assert_eq!(changed("a/src/lib.rs", old, ""), ["Adds one"]);
        assert!(changed("a/src/lib.rs", old, &added).is_empty());
        assert!(
            changed("b/lib.rs", old, &weaker).is_empty(),
            "outside the folder"
        );
        let ts = "it('shows it', () => { expect(1).toBe(1); });\nit('other', () => {});\n";
        assert_eq!(
            changed("a/web/x.test.ts", ts, &ts.replace("toBe(1)", "toBe(2)")),
            ["Shows"]
        );
        assert!(changed("a/web/x.test.ts", ts, &ts.replace("'other'", "'more'")).is_empty());
    }
}
