//! `expose`: the symbols of a component that other components may use (C0019).

use std::collections::{BTreeMap, BTreeSet};

use super::claims::{WitnessHop, Witnesses};
use super::components::{Component, ComponentHelpers};
use super::deps::DependencyHelpers;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scip::{ScipGraph, ScipRef, ScipSymbol, SymbolPath};
use crate::spec::{ClaimIds, Exposed, SPEC_FILE, Spec};

pub(super) struct ExposeHelpers;

/// The `expose` findings, and the witness of each `expose` line's claim.
#[derive(Default)]
pub(super) struct ExposeOutcome {
    pub(super) findings: Vec<Diagnostic>,
    pub(super) witnesses: Witnesses,
    /// `expose` claim ids that rest on a `generated` name, and why they are not checked.
    pub(super) declared: BTreeMap<String, String>,
}

impl ExposeHelpers {
    /// C0019: a reference from another component to a symbol that the owner's `expose`
    /// list does not cover (one finding per user, owner and symbol), and an `expose` name
    /// that covers no symbol of its component and no `generated` name of its spec (the
    /// line is then not checked against code). A component without `expose` limits nothing.
    /// References from a component's own descendants do not count: they are inside it.
    ///
    /// The witness of each `expose` line's claim: the hidden uses (on the first line, as
    /// no line names them), else one non-test use from another component per name.
    pub(super) fn check(
        components: &[Component],
        folders: &[&str],
        graph: &ScipGraph,
    ) -> ExposeOutcome {
        let exposing: BTreeMap<&str, &[Exposed]> = components
            .iter()
            .filter_map(|c| {
                let expose = c.spec.as_ref()?.expose.as_slice();
                (!expose.is_empty()).then_some((c.folder.as_str(), expose))
            })
            .collect();
        let mut outcome = ExposeOutcome::default();
        if exposing.is_empty() {
            return outcome;
        }
        let specs: BTreeMap<&str, &Spec> = components
            .iter()
            .filter_map(|c| Some((c.folder.as_str(), c.spec.as_ref()?)))
            .collect();
        let unknown = Self::unknown_names(&exposing, &specs, folders, graph);
        outcome.findings = unknown.findings;
        outcome.declared = unknown.declared;
        let by_id: BTreeMap<&str, &ScipSymbol> =
            graph.symbols.iter().map(|s| (s.id.as_str(), s)).collect();
        let hop = |r: &ScipRef, from: &str, to: &str, path: &SymbolPath| WitnessHop {
            from: r.from_id.clone(),
            from_name: r
                .from_id
                .as_deref()
                .and_then(|id| by_id.get(id))
                .and_then(|s| SymbolPath::parse(&s.symbol))
                .map(|p| p.short()),
            from_folder: Some(from.to_string()),
            to: r.to_id.clone(),
            to_name: path.short(),
            to_folder: Some(to.to_string()),
            file: r.from_file.clone(),
            line: r.line,
        };
        let mut refs: Vec<&ScipRef> = graph.refs.iter().filter(|r| !r.from_test).collect();
        refs.sort_by(|a, b| (&a.from_file, a.line).cmp(&(&b.from_file, b.line)));
        let mut seen = BTreeSet::new();
        let mut hidden: Witnesses = BTreeMap::new();
        let mut used: Witnesses = BTreeMap::new();
        for r in &graph.refs {
            let Some(hit) = Self::hidden(r, &exposing, folders, &by_id) else {
                continue;
            };
            if seen.insert((hit.from, hit.to, hit.path.short())) {
                outcome.findings.push(Self::finding(r, &hit));
                let id = ClaimIds::expose(hit.to, exposing[hit.to]);
                hidden
                    .entry(id)
                    .or_default()
                    .push(hop(r, hit.from, hit.to, &hit.path));
            }
        }
        let mut named = BTreeSet::new();
        for r in refs {
            let Some((from, to, path)) = Self::crossing(r, folders, &by_id) else {
                continue;
            };
            let Some(name) = exposing
                .get(to)
                .and_then(|names| names.iter().find(|e| path.is_covered_by(&e.name)))
            else {
                continue;
            };
            if !named.insert((to, name.name.as_str())) {
                continue;
            }
            let line = ClaimIds::expose_lines(exposing[to])
                .into_iter()
                .find(|line| line.iter().any(|e| e.line == name.line));
            if let Some(line) = line {
                used.entry(ClaimIds::expose(to, line))
                    .or_default()
                    .push(hop(r, from, to, &path));
            }
        }
        for (id, hops) in hidden {
            used.insert(id, hops);
        }
        outcome.witnesses = used;
        outcome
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
    /// outside the caller's own subtree: its user, owner and the symbol's path. A test-only
    /// symbol (a helper under `#[cfg(test)]`) is not API, so a use of it never crosses.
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
        let symbol = by_id.get(r.to_id.as_str()).filter(|s| !s.test)?;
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

    /// `expose` names that cover no non-test symbol of their component. A name that a
    /// `generated` line covers is no finding: its line is not checked against code.
    fn unknown_names(
        exposing: &BTreeMap<&str, &[Exposed]>,
        specs: &BTreeMap<&str, &Spec>,
        folders: &[&str],
        graph: &ScipGraph,
    ) -> ExposeOutcome {
        let mut paths: BTreeMap<&str, Vec<SymbolPath>> = BTreeMap::new();
        for symbol in graph.symbols.iter().filter(|s| !s.test) {
            if let Some(owner) = DependencyHelpers::owner(folders, &symbol.file)
                && exposing.contains_key(owner)
                && let Some(path) = SymbolPath::parse(&symbol.symbol)
            {
                paths.entry(owner).or_default().push(path);
            }
        }
        let mut out = ExposeOutcome::default();
        for (folder, expose) in exposing {
            let owned = paths.get(folder).map_or(&[][..], Vec::as_slice);
            for name in *expose {
                if owned.iter().any(|p| p.is_covered_by(&name.name)) {
                    continue;
                }
                if let Some(generated) = specs
                    .get(folder)
                    .and_then(|spec| spec.generated_for(&name.name))
                {
                    let line = ClaimIds::expose_lines(expose)
                        .into_iter()
                        .find(|line| line.iter().any(|e| e.line == name.line));
                    if let Some(line) = line {
                        out.declared
                            .entry(ClaimIds::expose(folder, line))
                            .or_insert_with(|| generated.why(&name.name));
                    }
                    continue;
                }
                out.findings.push(Diagnostic {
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
    const B_LIB: &str = "pub fn hello() -> u8 {\n    1\n}\npub fn other() -> u8 {\n    2\n}\npub struct Store;\nimpl Store {\n    pub fn open() -> Self {\n        Store\n    }\n}\npub mod inner;\n#[cfg(test)]\npub mod helpers {\n    pub fn fixture() -> u8 {\n        3\n    }\n}\n";
    const A_LIB: &str = "pub fn run() -> u8 {\n    crate::b::hello() + crate::b::other()\n}\npub fn store() -> crate::b::Store {\n    crate::b::Store::open()\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn uses_a_test_helper() {\n        assert_eq!(crate::b::helpers::fixture(), 3);\n    }\n}\n";

    fn rust_analyzer_available() -> bool {
        std::process::Command::new("rust-analyzer")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// One crate: `a` uses `b`; `b` exposes `b_expose`; `b/inner` (a child of `b`) uses
    /// `b::other`, which is not exposed. A test in `a` uses `b`'s test-only helper.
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

        let report = CheckHelpers::run(&dir, &ScipIndex::new(), CheckMode::AllStages).unwrap();
        let claim = report
            .claims
            .iter()
            .find(|c| c.label == "expose hello, Store, missing")
            .unwrap();
        assert_eq!(claim.verdict.name(), "violated");
        let hops: Vec<(&str, u32, &str)> = claim
            .witness
            .iter()
            .map(|h| (h.file.as_str(), h.line, h.to_name.as_str()))
            .collect();
        assert_eq!(hops, [("src/a/mod.rs", 2, "other")], "the hidden use");

        let fine = workspace("expose hello, other, Store");
        let report = CheckHelpers::run(&fine, &ScipIndex::new(), CheckMode::AllStages).unwrap();
        let claim = report
            .claims
            .iter()
            .find(|c| c.label == "expose hello, other, Store")
            .unwrap();
        assert_eq!(claim.verdict.name(), "proven");
        let names: Vec<&str> = claim.witness.iter().map(|h| h.to_name.as_str()).collect();
        assert_eq!(names, ["hello", "other", "Store"], "one use per name");

        let open = workspace("");
        assert!(c0019(&open).is_empty(), "no `expose`: no limit");

        let proposal = CheckHelpers::expose_proposal(&dir, &ScipIndex::new()).unwrap();
        assert_eq!(proposal["src/b"], ["Store", "hello", "other"]);
    }
}
