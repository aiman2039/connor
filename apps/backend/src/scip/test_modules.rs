//! Rust files that are test code because their parent module declares them under a test
//! attribute (`#[cfg(test)] mod fixture;`). Their path alone does not say so.

use std::path::Path;

use super::ScipHelpers;

pub(super) struct TestModules;

impl TestModules {
    /// True when a parent module file declares the module of `file` (repo-relative) under
    /// `#[cfg(test)]`, or declares it inside a parent that is itself such a test module.
    pub(super) fn is_test_module(workspace_root: &Path, file: &str) -> bool {
        Self::check(workspace_root, file, 0)
    }

    fn check(workspace_root: &Path, file: &str, depth: usize) -> bool {
        if depth > 32 || !file.ends_with(".rs") {
            return false;
        }
        let Some((name, parents)) = Self::parents(file) else {
            return false;
        };
        for parent in parents {
            let Ok(source) = std::fs::read_to_string(workspace_root.join(&parent)) else {
                continue;
            };
            match Self::declaration(&source, &name) {
                Some(true) => return true,
                Some(false) => return Self::check(workspace_root, &parent, depth + 1),
                None => {}
            }
        }
        false
    }

    /// The module name of `file` and the files that can declare it (`mod.rs`, `lib.rs`,
    /// `main.rs` next to it, or `<dir>.rs`). `None` for a crate root.
    fn parents(file: &str) -> Option<(String, Vec<String>)> {
        let (dir, name) = if let Some(module_dir) = file.strip_suffix("/mod.rs") {
            module_dir.rsplit_once('/')?
        } else {
            let (dir, base) = file.rsplit_once('/')?;
            if matches!(base, "lib.rs" | "main.rs") {
                return None;
            }
            (dir, base.strip_suffix(".rs")?)
        };
        let parents = ["mod.rs", "lib.rs", "main.rs"]
            .iter()
            .map(|f| format!("{dir}/{f}"))
            .chain(std::iter::once(format!("{dir}.rs")))
            .collect();
        Some((name.to_string(), parents))
    }

    /// `Some(test)` when `source` declares `mod <name>;`, where `test` says whether a test
    /// attribute stands right above it or before it on the same line. `None` when it does
    /// not declare the module.
    fn declaration(source: &str, name: &str) -> Option<bool> {
        let lines: Vec<(Vec<&str>, &str)> = source
            .lines()
            .map(|l| Self::split_attributes(l.trim()))
            .collect();
        let at = lines
            .iter()
            .position(|(_, rest)| Self::declares(rest, name))?;
        let inline = lines[at]
            .0
            .iter()
            .any(|a| ScipHelpers::is_test_attribute(a));
        let above = lines[..at]
            .iter()
            .rev()
            .take_while(|(attrs, rest)| !attrs.is_empty() && rest.is_empty())
            .flat_map(|(attrs, _)| attrs)
            .any(|a| ScipHelpers::is_test_attribute(a));
        Some(inline || above)
    }

    /// The leading `#[…]` attributes of `line` and the text after them.
    fn split_attributes(line: &str) -> (Vec<&str>, &str) {
        let mut attrs = Vec::new();
        let mut rest = line;
        while rest.starts_with("#[") {
            let mut depth = 0usize;
            let Some(end) = rest.char_indices().find_map(|(i, c)| {
                match c {
                    '[' => depth += 1,
                    ']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i);
                        }
                    }
                    _ => {}
                }
                None
            }) else {
                break;
            };
            attrs.push(&rest[..=end]);
            rest = rest[end + 1..].trim_start();
        }
        (attrs, rest)
    }

    fn declares(line: &str, name: &str) -> bool {
        let mut rest = line;
        if let Some(after) = rest.strip_prefix("pub") {
            rest = after.trim_start();
            if rest.starts_with('(') {
                let Some(close) = rest.find(')') else {
                    return false;
                };
                rest = rest[close + 1..].trim_start();
            }
        }
        rest.strip_prefix("mod ")
            .map(str::trim)
            .and_then(|r| r.strip_suffix(';'))
            .is_some_and(|r| r.trim() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_declared_under_cfg_test_is_test_code() {
        let dir = crate::scope::TestRepo::new("scip-test-modules");
        let write = |rel: &str, text: &str| {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "a/src/lib.rs",
            "mod real;\n#[cfg(test)]\nmod contract;\n#[cfg(all(test, unix))]\npub(crate) mod fixture;\n#[cfg(test)] mod inline;\n",
        );
        write("a/src/real.rs", "pub fn f() {}\n");
        write("a/src/contract.rs", "fn g() {}\n");
        write("a/src/fixture/mod.rs", "pub(crate) mod alpha;\n");
        write("a/src/fixture/alpha.rs", "fn h() {}\n");
        write("a/src/inline.rs", "fn i() {}\n");
        for (file, test) in [
            ("a/src/lib.rs", false),
            ("a/src/real.rs", false),
            ("a/src/contract.rs", true),
            ("a/src/fixture/mod.rs", true),
            ("a/src/fixture/alpha.rs", true),
            ("a/src/inline.rs", true),
            ("a/src/missing.rs", false),
        ] {
            assert_eq!(TestModules::is_test_module(&dir, file), test, "{file}");
        }
    }
}
