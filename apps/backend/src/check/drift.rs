use std::path::Path;

use super::diagnostic::{Code, Diagnostic, Stage};
use crate::api::{ApiHelpers, BASELINE_FILE, ComponentDrift};
use crate::error::BackendError;
use crate::scip::ScipGraph;

pub(super) struct DriftHelpers;

impl DriftHelpers {
    /// C0013: one finding per component whose public API differs from the approved
    /// baseline. A repo without a baseline file has no C0013 findings.
    pub(super) fn check(
        workspace_root: &Path,
        folders: &[&str],
        graph: &ScipGraph,
    ) -> Result<Vec<Diagnostic>, BackendError> {
        let Some(baseline) = ApiHelpers::read(workspace_root)? else {
            return Ok(Vec::new());
        };
        let current = ApiHelpers::surface(graph, folders);
        Ok(ApiHelpers::diff(&baseline, &current)
            .iter()
            .map(Self::finding)
            .collect())
    }

    fn finding(drift: &ComponentDrift) -> Diagnostic {
        let folder = &drift.component;
        Diagnostic {
            file: BASELINE_FILE.to_string(),
            line: None,
            code: Code::C0013,
            message: format!(
                "public API of `{folder}` changed since the approved baseline: {}",
                drift.summary()
            ),
            help: Some(
                "review with `connor api diff`; approve with `connor api snapshot`".to_string(),
            ),
            component: Some(folder.clone()),
            target: Some(folder.clone()),
            stage: Stage::Dependencies,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::check::{CheckHelpers, CheckMode, CheckReport};
    use crate::scip::ScipIndex;

    const META: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }";
    const B_LIB: &str = "pub const NAME: &str = \"b\";\n";

    fn rust_analyzer_available() -> bool {
        std::process::Command::new("rust-analyzer")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// One crate, two module components: `a` has public and private items, `b` one const.
    fn workspace(a_lib: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-drift-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, content) in [
            (".connor.jsonc", META),
            (
                "Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
            ),
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/a/.connor.jsonc", META),
            ("src/a/mod.rs", a_lib),
            ("src/b/.connor.jsonc", META),
            ("src/b/mod.rs", B_LIB),
        ] {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    const A_LIB: &str = "pub struct Point {\n    pub x: u8,\n    y: u8,\n}\n\nimpl Point {\n    pub fn new(x: u8) -> Self {\n        Self { x, y: 0 }\n    }\n    fn hidden(&self) -> u8 {\n        self.y\n    }\n}\n\npub fn run(n: u8) -> u8 {\n    Point::new(n).hidden()\n}\n\npub(crate) fn inner() {}\n\nfn private() {}\n";

    fn check(dir: &Path) -> CheckReport {
        CheckHelpers::run(dir, &ScipIndex::new(), CheckMode::AllStages).unwrap()
    }

    fn snapshot(dir: &Path) {
        let api = CheckHelpers::api_surface(dir, &ScipIndex::new()).unwrap();
        ApiHelpers::write(dir, &api).unwrap();
    }

    fn drift(dir: &Path) -> Vec<ComponentDrift> {
        let baseline = ApiHelpers::read(dir).unwrap().unwrap();
        let current = CheckHelpers::api_surface(dir, &ScipIndex::new()).unwrap();
        ApiHelpers::diff(&baseline, &current)
    }

    #[test]
    fn real_index_baseline_drift_is_c0013() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let dir = workspace(A_LIB);
        // No baseline: no finding.
        assert!(check(&dir).diagnostics.is_empty());

        snapshot(&dir);
        let baseline = ApiHelpers::read(&dir).unwrap().unwrap();
        let names: Vec<(&str, &str)> = baseline.components["src/a"]
            .iter()
            .map(|i| (i.name.as_str(), i.signature.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("a", "pub mod a"),
                ("run", "pub fn run(n: u8) -> u8"),
                ("Point", "pub struct Point"),
                ("x", "pub x: u8"),
                ("new", "pub fn new(x: u8) -> Self"),
            ]
        );
        assert_eq!(baseline.components["src/b"][1].name, "NAME");
        assert!(check(&dir).diagnostics.is_empty());
        assert!(drift(&dir).is_empty());

        // Change a public signature, add one item, remove one.
        let changed = A_LIB
            .replace("pub fn run(n: u8) -> u8", "pub fn run(n: u16) -> u8")
            .replace("Point::new(n)", "Point::new(n as u8)")
            .replace("pub(crate) fn inner() {}", "pub fn added() {}")
            .replace("    pub x: u8,", "    x: u8,");
        std::fs::write(dir.join("src/a/mod.rs"), changed).unwrap();
        let report = check(&dir);
        let found: Vec<(Code, &str, &str)> = report
            .diagnostics
            .iter()
            .map(|d| (d.code, d.file.as_str(), d.message.as_str()))
            .collect();
        assert_eq!(
            found,
            [(
                Code::C0013,
                "connor-api.json",
                "public API of `src/a` changed since the approved baseline: 1 added, 1 removed, 1 changed"
            )]
        );
        let found = drift(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].added[0].name, "added");
        assert_eq!(found[0].removed[0].name, "x");
        assert_eq!(found[0].changed[0].before, "pub fn run(n: u8) -> u8");
        assert_eq!(found[0].changed[0].after, "pub fn run(n: u16) -> u8");
        let json = serde_json::to_value(&found).unwrap();
        assert_eq!(json[0]["component"], "src/a");
        assert_eq!(json[0]["changed"][0]["after"], "pub fn run(n: u16) -> u8");

        // An `allow` in the component's spec suppresses the finding.
        std::fs::write(
            dir.join("src/a/.connor.md"),
            "```connor\ncomponent src/a\nallow C0013 src/a reason \"breaking change planned\"\n```\n",
        )
        .unwrap();
        assert!(check(&dir).diagnostics.is_empty());

        // Approving clears the drift; the allow is now unused.
        snapshot(&dir);
        assert!(drift(&dir).is_empty());
        let report = check(&dir);
        let codes: Vec<Code> = report.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, [Code::C0007]);
    }
}
