//! `expose`: the symbols of a component that other components may use (C0019).

use std::collections::{BTreeMap, BTreeSet};

use super::components::{Component, ComponentHelpers};
use super::deps::DependencyHelpers;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scip::{ScipGraph, ScipRef, ScipSymbol, SymbolPath};
use crate::spec::{Exposed, SPEC_FILE};

pub(super) struct ExposeHelpers;

impl ExposeHelpers {
    /// C0019: a reference from another component to a symbol that the owner's `expose`
    /// list does not cover (one finding per user, owner and symbol), and an `expose` name
    /// that covers no symbol of its component. A component without `expose` limits nothing.
    /// References from a component's own descendants do not count: they are inside it.
    pub(super) fn check(
        components: &[Component],
        folders: &[&str],
        graph: &ScipGraph,
    ) -> Vec<Diagnostic> {
        let exposing: BTreeMap<&str, &[Exposed]> = components
            .iter()
            .filter_map(|c| {
                let expose = c.spec.as_ref()?.expose.as_slice();
                (!expose.is_empty()).then_some((c.folder.as_str(), expose))
            })
            .collect();
        if exposing.is_empty() {
            return Vec::new();
        }
        let mut out = Self::unknown_names(&exposing, folders, graph);
        let by_id: BTreeMap<&str, &ScipSymbol> =
            graph.symbols.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut seen = BTreeSet::new();
        for r in &graph.refs {
            let Some(hit) = Self::hidden(r, &exposing, folders, &by_id) else {
                continue;
            };
            if seen.insert((hit.from, hit.to, hit.path.short())) {
                out.push(Self::finding(r, &hit));
            }
        }
        out
    }

    /// Each component that other components use, with the item names they use today
    /// (the type for a method or field), sorted: a first `expose` list.
    pub(super) fn proposal(folders: &[&str], graph: &ScipGraph) -> BTreeMap<String, Vec<String>> {
        let by_id: BTreeMap<&str, &ScipSymbol> =
            graph.symbols.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for r in &graph.refs {
            let Some((_, to, path)) = Self::crossing(r, folders, &by_id) else {
                continue;
            };
            out.entry(to.to_string())
                .or_default()
                .insert(path.item().to_string());
        }
        out.into_iter()
            .map(|(folder, names)| (folder, names.into_iter().collect()))
            .collect()
    }

    /// A reference that counts as a dependency and leaves its component for a symbol
    /// outside the caller's own subtree: its user, owner and the symbol's path.
    fn crossing<'a>(
        r: &ScipRef,
        folders: &[&'a str],
        by_id: &BTreeMap<&str, &ScipSymbol>,
    ) -> Option<(&'a str, &'a str, SymbolPath)> {
        DependencyHelpers::via(r)?;
        let from = DependencyHelpers::owner(folders, &r.from_file)?;
        let to = DependencyHelpers::owner(folders, &r.to_file)?;
        if !DependencyHelpers::counts(from, to) || ComponentHelpers::is_inside(from, to) {
            return None;
        }
        let symbol = by_id.get(r.to_id.as_str())?;
        Some((from, to, SymbolPath::parse(&symbol.symbol)?))
    }

    fn hidden<'a>(
        r: &ScipRef,
        exposing: &BTreeMap<&str, &[Exposed]>,
        folders: &[&'a str],
        by_id: &BTreeMap<&str, &ScipSymbol>,
    ) -> Option<Hidden<'a>> {
        let (from, to, path) = Self::crossing(r, folders, by_id)?;
        let expose = exposing.get(to)?;
        if expose.iter().any(|e| path.is_covered_by(&e.name)) {
            return None;
        }
        Some(Hidden { from, to, path })
    }

    fn finding(r: &ScipRef, hit: &Hidden<'_>) -> Diagnostic {
        let via = DependencyHelpers::via(r).unwrap_or_default();
        let short = hit.path.short();
        Diagnostic {
            file: r.from_file.clone(),
            line: Some(r.line as usize),
            code: Code::C0019,
            message: format!(
                "`{}` uses `{short}` of `{}` ({via}), which `{}` does not expose",
                hit.from, hit.to, hit.to
            ),
            help: Some(format!(
                "use an exposed symbol of `{}`, or add `{}` to `expose` in `{}`",
                hit.to,
                hit.path.item(),
                ComponentHelpers::rel_file(hit.to, SPEC_FILE)
            )),
            component: Some(hit.from.to_string()),
            target: Some(hit.to.to_string()),
            stage: Stage::Dependencies,
        }
    }

    /// `expose` names that cover no non-test symbol of their component.
    fn unknown_names(
        exposing: &BTreeMap<&str, &[Exposed]>,
        folders: &[&str],
        graph: &ScipGraph,
    ) -> Vec<Diagnostic> {
        let mut paths: BTreeMap<&str, Vec<SymbolPath>> = BTreeMap::new();
        for symbol in graph.symbols.iter().filter(|s| !s.test) {
            if let Some(owner) = DependencyHelpers::owner(folders, &symbol.file)
                && exposing.contains_key(owner)
                && let Some(path) = SymbolPath::parse(&symbol.symbol)
            {
                paths.entry(owner).or_default().push(path);
            }
        }
        let mut out = Vec::new();
        for (folder, expose) in exposing {
            let owned = paths.get(folder).map_or(&[][..], Vec::as_slice);
            for name in *expose {
                if owned.iter().any(|p| p.is_covered_by(&name.name)) {
                    continue;
                }
                out.push(Diagnostic {
                    file: ComponentHelpers::rel_file(folder, SPEC_FILE),
                    line: Some(name.line),
                    code: Code::C0019,
                    message: format!(
                        "`expose {}` names no symbol of `{folder}` (outside tests)",
                        name.name
                    ),
                    help: Some(
                        "fix the name (write a method as `Type::method`), or remove it".to_string(),
                    ),
                    component: Some(folder.to_string()),
                    target: Some(format!("{folder}|expose|{}", name.name)),
                    stage: Stage::Dependencies,
                });
            }
        }
        out
    }
}

/// A use of a symbol its owner does not expose.
struct Hidden<'a> {
    from: &'a str,
    to: &'a str,
    path: SymbolPath,
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::check::{CheckHelpers, CheckMode, Code};
    use crate::scip::ScipIndex;

    const META: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }";
    const B_LIB: &str = "pub fn hello() -> u8 {\n    1\n}\npub fn other() -> u8 {\n    2\n}\npub struct Store;\nimpl Store {\n    pub fn open() -> Self {\n        Store\n    }\n}\npub mod inner;\n";
    const A_LIB: &str = "pub fn run() -> u8 {\n    crate::b::hello() + crate::b::other()\n}\npub fn store() -> crate::b::Store {\n    crate::b::Store::open()\n}\n";

    fn rust_analyzer_available() -> bool {
        std::process::Command::new("rust-analyzer")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// One crate: `a` uses `b`; `b` exposes `b_expose`; `b/inner` (a child of `b`) uses
    /// `b::other`, which is not exposed.
    fn workspace(b_expose: &str) -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("expose-test");
        let spec = |body: &str| format!("# X\n\n```connor\n{body}\n```\n");
        for (path, content) in [
            (".connor.jsonc", META.to_string()),
            (
                "Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n".to_string(),
            ),
            ("src/lib.rs", "pub mod a;\npub mod b;\n".to_string()),
            ("src/a/.connor.jsonc", META.to_string()),
            ("src/a/.connor.md", spec("component src/a\nuses src/b")),
            ("src/a/mod.rs", A_LIB.to_string()),
            ("src/b/.connor.jsonc", META.to_string()),
            ("src/b/.connor.md", spec(&format!("component src/b\n{b_expose}"))),
            ("src/b/mod.rs", B_LIB.to_string()),
            ("src/b/inner/.connor.jsonc", META.to_string()),
            ("src/b/inner/.connor.md", spec("component src/b/inner\nuses src/b")),
            (
                "src/b/inner/mod.rs",
                "pub fn twice() -> u8 {\n    super::other() * 2\n}\n".to_string(),
            ),
        ] {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    fn c0019(dir: &Path) -> Vec<(String, Option<usize>, String)> {
        CheckHelpers::run(dir, &ScipIndex::new(), CheckMode::AllStages)
            .unwrap()
            .diagnostics
            .into_iter()
            .filter(|d| d.code == Code::C0019)
            .map(|d| (d.file, d.line, d.message))
            .collect()
    }

    #[test]
    fn real_index_a_hidden_symbol_and_an_unknown_name_are_c0019() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let dir = workspace("expose hello, Store, missing");
        assert_eq!(
            c0019(&dir),
            [
                (
                    "src/a/mod.rs".to_string(),
                    Some(2),
                    "`src/a` uses `other` of `src/b` (calls `other()`), which `src/b` does not expose"
                        .to_string()
                ),
                (
                    "src/b/.connor.md".to_string(),
                    Some(5),
                    "`expose missing` names no symbol of `src/b` (outside tests)".to_string()
                ),
            ],
            "`Store` covers `Store::open`; the child `src/b/inner` may use `other`"
        );

        let open = workspace("");
        assert!(c0019(&open).is_empty(), "no `expose`: no limit");

        let proposal = CheckHelpers::expose_proposal(&dir, &ScipIndex::new()).unwrap();
        assert_eq!(proposal["src/b"], ["Store", "hello", "other"]);
    }
}
