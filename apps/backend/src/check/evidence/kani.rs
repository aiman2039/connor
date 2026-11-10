//! `by kani <folder>.<harness>`: a Kani bounded model-checking harness (`#[kani::proof]`).
//! Harnesses usually sit behind `#[cfg(kani)]`, so the index does not have them: they are
//! found with tree-sitter in the Rust files the component owns.

use std::path::Path;

use super::super::deps::DependencyHelpers;

/// Where one harness is.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct KaniHarness {
    /// Repo-relative file.
    pub(super) file: String,
    /// 1-based line of the function name.
    pub(super) line: u32,
    /// The folder with the crate's `Cargo.toml`, where `cargo kani` runs (`.` for the root).
    pub(super) crate_dir: String,
}

/// One `#[kani::proof]` function of a file.
struct Found {
    name: String,
    line: u32,
    /// The modules around it: the file's module path, then inline `mod` blocks.
    modules: Vec<String>,
}

pub(super) struct KaniHarnesses;

impl KaniHarnesses {
    /// The one `#[kani::proof]` function `name` (`check_x` or `proofs::check_x`) means in
    /// `folder`; `Err` says why there is none.
    pub(super) fn find(
        workspace_root: &Path,
        folders: &[&str],
        folder: &str,
        name: &str,
    ) -> Result<KaniHarness, String> {
        let mut prefix: Vec<String> = name.split("::").map(ToString::to_string).collect();
        let last = prefix.pop().unwrap_or_default();
        let mut found: Vec<KaniHarness> = Vec::new();
        let walk = ignore::WalkBuilder::new(workspace_root.join(folder))
            .hidden(true)
            .filter_entry(|e| !matches!(e.file_name().to_str(), Some("target" | "node_modules")))
            .build();
        for entry in walk.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let Ok(rel) = path.strip_prefix(workspace_root) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if DependencyHelpers::owner(folders, &rel) != Some(folder) {
                continue;
            }
            let Ok(source) = std::fs::read_to_string(path) else {
                continue;
            };
            if !source.contains("kani::proof") {
                continue;
            }
            for harness in Self::harnesses(&source, &rel) {
                if harness.name == last && harness.modules.ends_with(&prefix) {
                    found.push(KaniHarness {
                        crate_dir: Self::crate_dir(workspace_root, &rel),
                        file: rel.clone(),
                        line: harness.line,
                    });
                }
            }
        }
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(format!(
                "names no `#[kani::proof]` harness `{name}` in `{folder}`"
            )),
            n => {
                let shown: Vec<String> = found
                    .iter()
                    .take(3)
                    .map(|h| format!("{}:{}", h.file, h.line))
                    .collect();
                Err(format!(
                    "is ambiguous: `{name}` names {n} harnesses ({}); qualify it with its module",
                    shown.join(", ")
                ))
            }
        }
    }

    /// Every `#[kani::proof]` (or `#[kani::proof_for_contract(…)]`) function of a file.
    fn harnesses(source: &str, rel: &str) -> Vec<Found> {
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
        Self::walk(tree.root_node(), source, &Self::file_modules(rel), &mut out);
        out
    }

    fn walk(node: tree_sitter::Node<'_>, source: &str, modules: &[String], out: &mut Vec<Found>) {
        let text = |n: tree_sitter::Node<'_>| n.utf8_text(source.as_bytes()).unwrap_or_default();
        let mut cursor = node.walk();
        let mut proof = false;
        for child in node.children(&mut cursor) {
            match child.kind() {
                "attribute_item" => {
                    let compact: String = text(child).split_whitespace().collect();
                    proof |= compact.starts_with("#[kani::proof");
                    continue;
                }
                "line_comment" | "block_comment" => continue,
                "function_item" if proof => {
                    if let Some(name) = child.child_by_field_name("name") {
                        out.push(Found {
                            name: text(name).to_string(),
                            line: name.start_position().row as u32 + 1,
                            modules: modules.to_vec(),
                        });
                    }
                }
                "mod_item" => {
                    if let (Some(name), Some(body)) = (
                        child.child_by_field_name("name"),
                        child.child_by_field_name("body"),
                    ) {
                        let mut inner = modules.to_vec();
                        inner.push(text(name).to_string());
                        Self::walk(body, source, &inner, out);
                    }
                }
                _ => {}
            }
            proof = false;
        }
    }

    /// The module path of a file under `src/`: `a/src/x/y.rs` is `x::y`; `lib.rs`,
    /// `main.rs` and `mod.rs` add nothing.
    fn file_modules(rel: &str) -> Vec<String> {
        let inside = rel.rsplit_once("src/").map_or(rel, |(_, rest)| rest);
        let inside = inside.strip_suffix(".rs").unwrap_or(inside);
        let parts: Vec<&str> = inside.split('/').collect();
        let mut out: Vec<String> = parts.iter().map(ToString::to_string).collect();
        if matches!(parts.last(), Some(&("lib" | "main" | "mod"))) {
            out.pop();
        }
        if !rel.contains("src/") {
            // Outside `src/` (for example `tests/x.rs`): only the file stem is a module.
            out = parts.last().map(ToString::to_string).into_iter().collect();
        }
        out
    }

    /// The nearest folder above `rel` with a `Cargo.toml`, repo-relative; `.` at the root.
    fn crate_dir(workspace_root: &Path, rel: &str) -> String {
        let mut dir = rel.rsplit_once('/').map_or(".", |(d, _)| d).to_string();
        while dir != "." && !workspace_root.join(&dir).join("Cargo.toml").is_file() {
            dir = dir.rsplit_once('/').map_or(".", |(d, _)| d).to_string();
        }
        dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harnesses_are_found_by_name_and_module() {
        let dir = crate::scope::TestRepo::new("kani-find");
        let files = [
            ("a/Cargo.toml", "[package]\nname = \"a\"\n"),
            (
                "a/src/lib.rs",
                "pub fn add(x: u8) -> u8 { x }\n\n#[cfg(kani)]\nmod proofs {\n    #[kani::proof]\n    #[kani::unwind(3)]\n    fn no_overflow() {}\n\n    fn helper() {}\n\n    #[test]\n    fn twin() {}\n}\n",
            ),
            (
                "a/src/more.rs",
                "#[kani::proof]\nfn twin() {}\n#[kani::proof_for_contract(add)]\nfn contract() {}\n",
            ),
            (
                "a/src/other.rs",
                "mod x {\n    #[kani::proof]\n    fn twin() {}\n}\n",
            ),
        ];
        for (path, content) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let find = |name: &str| KaniHarnesses::find(&dir, &["a"], "a", name);
        assert_eq!(
            find("no_overflow"),
            Ok(KaniHarness {
                file: "a/src/lib.rs".to_string(),
                line: 7,
                crate_dir: "a".to_string(),
            })
        );
        assert_eq!(find("proofs::no_overflow").unwrap().line, 7);
        assert!(
            find("other::no_overflow")
                .unwrap_err()
                .contains("no `#[kani::proof]`")
        );
        assert!(find("helper").unwrap_err().contains("no `#[kani::proof]`"));
        assert!(find("twin").unwrap_err().contains("names 2 harnesses"));
        assert_eq!(find("more::twin").unwrap().file, "a/src/more.rs");
        assert_eq!(find("x::twin").unwrap().file, "a/src/other.rs");
        assert_eq!(find("contract").unwrap().line, 4);
    }

    #[test]
    fn file_modules_follow_the_src_layout() {
        assert!(KaniHarnesses::file_modules("a/src/lib.rs").is_empty());
        assert_eq!(KaniHarnesses::file_modules("a/src/x/y.rs"), ["x", "y"]);
        assert_eq!(KaniHarnesses::file_modules("a/src/x/mod.rs"), ["x"]);
        assert_eq!(KaniHarnesses::file_modules("a/tests/it.rs"), ["it"]);
    }
}
