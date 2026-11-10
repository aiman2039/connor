use super::*;
use crate::check::{CheckHelpers, CheckMode, CheckReport};
use crate::scip::ScipIndex;
use crate::scip::cache::IndexerKind;

const SPEC: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }\n";

fn md(dsl: &str) -> String {
    format!("# T\n\n```connor\n{dsl}```\n")
}

fn manifest(name: &str, deps: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{deps}")
}

/// `app` (lib, bin, integration test) -> `mid` -> `base`; `app` dev-depends on `base`;
/// `base` has a build script (never run).
fn workspace(tag: &str) -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new(&format!("scip-crates-{tag}"));
    let files = [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"base\", \"mid\", \"app\"]\nresolver = \"2\"\n".to_string(),
        ),
        (".connor.jsonc", SPEC.to_string()),
        ("base/Cargo.toml", manifest("base", "")),
        ("base/build.rs", "fn main() {}\n".to_string()),
        (
            "base/src/lib.rs",
            "pub fn value() -> u8 {\n    1\n}\npub struct Item;\nimpl Item {\n    pub fn get(&self) -> u8 {\n        value()\n    }\n}\n"
                .to_string(),
        ),
        (
            "mid/Cargo.toml",
            manifest("mid", "[dependencies]\nbase = { path = \"../base\" }\n"),
        ),
        (
            "mid/src/lib.rs",
            "pub fn double() -> u8 {\n    base::value() * 2\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        assert_eq!(super::double(), 2);\n    }\n}\n"
                .to_string(),
        ),
        (
            "app/Cargo.toml",
            manifest(
                "app",
                "[dependencies]\nmid = { path = \"../mid\" }\n[dev-dependencies]\nbase = { path = \"../base\" }\n",
            ),
        ),
        ("app/src/lib.rs", "pub fn run() -> u8 {\n    mid::double()\n}\n".to_string()),
        ("app/src/main.rs", "fn main() {\n    let _ = app::run();\n}\n".to_string()),
        ("app/tests/t.rs", "#[test]\nfn t() {\n    assert_eq!(base::value(), 1);\n}\n".to_string()),
    ];
    for (path, body) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    for (folder, dsl) in [
        ("base", "component base\n"),
        ("mid", "component mid\nuses base\n"),
        (
            "app",
            "component app\nuses mid\nflow f\n  app.run -> mid.double\n  app.run ~> base.value\n  mid.double -> app.run\n",
        ),
    ] {
        std::fs::write(dir.join(folder).join(".connor.jsonc"), SPEC).unwrap();
        std::fs::write(dir.join(folder).join(".connor.md"), md(dsl)).unwrap();
    }
    // As in a real repo: the first `cargo metadata` would write it and change every key.
    let lock = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(&dir)
        .envs(NoBuild::ENV)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{lock:?}");
    dir
}

/// A leaf edit: `app` now calls `base` directly (an undeclared dependency).
const APP_EDIT: &str = "pub fn run() -> u8 {\n    mid::double()\n}\npub fn direct() -> u8 {\n    base::Item.get()\n}\n";

fn rust_analyzer_available() -> bool {
    std::process::Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn check(dir: &Path) -> CheckReport {
    CheckHelpers::run(dir, &ScipIndex::new(), CheckMode::AllStages).unwrap()
}

/// Symbols and references of the Rust index, without hover text (a bin or test crate's
/// root reads `extern crate <package>` instead of `extern crate <target>`).
fn facts(dir: &Path) -> (Vec<String>, Vec<String>) {
    let graph = ScipIndex::new().load(dir).unwrap();
    let mut symbols: Vec<String> = graph
        .symbols
        .iter()
        .map(|s| format!("{} {} {} {} {}", s.id, s.file, s.line, s.name, s.kind))
        .collect();
    let mut refs: Vec<String> = graph
        .refs
        .iter()
        .map(|r| format!("{:?} {} {} {}", r.from_id, r.to_id, r.from_file, r.line))
        .collect();
    symbols.sort();
    refs.sort();
    (symbols, refs)
}

fn crate_keys(dir: &Path) -> BTreeMap<String, String> {
    let plan = IndexCacheHelpers::plan(dir)
        .into_iter()
        .find(|p| p.kind == IndexerKind::Rust)
        .unwrap();
    let crates = RustCrates::remembered(&plan.key).expect("indexed per package");
    crates.crates.into_iter().map(|c| (c.name, c.key)).collect()
}

/// The per-package index after a leaf edit re-indexes only the leaf, and `connor check`
/// on it gives the same findings, claims, symbols and references as one whole-workspace
/// `rust-analyzer scip .` run of the same sources.
#[test]
fn per_package_index_matches_a_full_workspace_index() {
    if !rust_analyzer_available() {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    let inc = workspace("inc");
    let cold = check(&inc);
    let mut members = RustCrates::take_last_members_for_test();
    members.sort();
    assert_eq!(members, ["app", "base", "mid"], "a cold build is one run");
    assert!(cold.index.iter().any(|s| s.indexer == "rust"));
    let before = crate_keys(&inc);

    std::fs::write(inc.join("app/src/lib.rs"), APP_EDIT).unwrap();
    let after_keys = crate_keys(&inc);
    assert_ne!(after_keys["app"], before["app"]);
    assert_eq!(
        after_keys["mid"], before["mid"],
        "mid does not depend on app"
    );
    assert_eq!(after_keys["base"], before["base"]);
    let incremental = check(&inc);
    assert_eq!(
        RustCrates::take_last_members_for_test(),
        ["app"],
        "a leaf edit re-indexes the leaf only"
    );

    let full = workspace("full");
    std::fs::write(full.join("app/src/lib.rs"), APP_EDIT).unwrap();
    RustCrates::workspace_only_for_test(true);
    let whole = check(&full);
    let whole_facts = facts(&full);
    RustCrates::workspace_only_for_test(false);
    assert!(
        !IndexCacheHelpers::cache_root(&full)
            .join(CRATES_DIR)
            .exists(),
        "the full index ran as one workspace"
    );

    assert!(
        incremental
            .diagnostics
            .iter()
            .any(|d| d.code == crate::check::Code::C0004),
        "{:?}",
        incremental.diagnostics
    );
    assert!(!incremental.claims.is_empty());
    assert_eq!(incremental.diagnostics, whole.diagnostics);
    assert_eq!(incremental.claims, whole.claims);
    let inc_facts = facts(&inc);
    assert!(
        inc_facts.0.iter().any(|s| s.contains("base/build.rs")),
        "build.rs is indexed"
    );
    assert_eq!(inc_facts.0, whole_facts.0, "symbols");
    assert_eq!(inc_facts.1, whole_facts.1, "references");

    // A dependency edit re-indexes it and every package that depends on it.
    std::fs::write(inc.join("base/src/lib.rs"), "pub fn value() -> u8 {\n    2\n}\npub struct Item;\nimpl Item {\n    pub fn get(&self) -> u8 {\n        value()\n    }\n}\n").unwrap();
    check(&inc);
    let mut members = RustCrates::take_last_members_for_test();
    members.sort();
    assert_eq!(members, ["app", "base", "mid"]);
}

fn package(name: &str, folder: &str, deps: &[&str]) -> LocalPackage {
    LocalPackage {
        name: name.to_string(),
        folder: folder.to_string(),
        deps: deps.iter().map(|d| (*d).to_string()).collect(),
    }
}

#[test]
fn package_keys_follow_their_sources_and_dependencies() {
    let packages = [
        package("root", ".", &[]),
        package("base", "crates/base", &[]),
        package("app", "crates/app", &["crates/base"]),
    ];
    let mut sources: SourceMap = [
        ("Cargo.toml", "1"),
        ("src/lib.rs", "1"),
        ("crates/base/src/lib.rs", "1"),
        ("crates/app/src/main.rs", "1"),
        ("README.md", "1"),
    ]
    .into_iter()
    .map(|(p, id)| (p.to_string(), id.to_string()))
    .collect();
    let keys = |sources: &SourceMap| -> BTreeMap<String, String> {
        RustCrates::keys(&packages, sources, "t")
            .crates
            .into_iter()
            .map(|c| (c.name, c.key))
            .collect()
    };
    let start = keys(&sources);
    let changed = |sources: &SourceMap| -> Vec<String> {
        let now = keys(sources);
        start
            .iter()
            .filter(|(name, key)| now[*name] != **key)
            .map(|(name, _)| name.clone())
            .collect()
    };
    sources.insert("README.md".into(), "2".into());
    assert!(changed(&sources).is_empty(), "not a Rust input");
    sources.insert("crates/app/src/main.rs".into(), "2".into());
    assert_eq!(changed(&sources), ["app"], "a leaf edit");
    sources.insert("crates/app/src/main.rs".into(), "1".into());
    sources.insert("crates/base/src/new.rs".into(), "1".into());
    assert_eq!(changed(&sources), ["app", "base"], "a dependency edit");
    sources.remove("crates/base/src/new.rs");
    sources.insert("src/lib.rs".into(), "2".into());
    assert_eq!(
        changed(&sources),
        ["root"],
        "the root package owns only its own files"
    );
    sources.insert("src/lib.rs".into(), "1".into());
    sources.insert("crates/base/Cargo.toml".into(), "1".into());
    assert_eq!(
        changed(&sources),
        ["app", "base", "root"],
        "a manifest changes every key"
    );
    sources.remove("crates/base/Cargo.toml");
    assert!(
        changed(&sources).is_empty(),
        "the same content gives the same keys"
    );
}

/// A linked worktree reads the main checkout's package index of the same key, and never
/// touches it.
#[test]
fn a_package_index_from_the_main_checkout_is_read_only() {
    let main = crate::scope::TestRepo::new("scip-crates-main");
    let tree = crate::scope::TestRepo::new("scip-crates-tree");
    let krate = CrateKey {
        name: "app".to_string(),
        folder: "app".to_string(),
        key: "k1".to_string(),
    };
    let mut index = scip::types::Index::new();
    index.metadata = Some(scip::types::Metadata::new()).into();
    let mut doc = scip::types::Document::new();
    doc.relative_path = "app/src/lib.rs".to_string();
    index.documents.push(doc);
    let file = RustCrates::file(&main, &krate);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, index.write_to_bytes().unwrap()).unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    std::fs::File::options()
        .append(true)
        .open(&file)
        .unwrap()
        .set_modified(old)
        .unwrap();

    let found = RustCrates::cached(&tree, Some(&main), &krate).expect("reads main's index");
    assert_eq!(found.documents.len(), 1);
    assert_eq!(
        std::fs::metadata(&file).unwrap().modified().unwrap(),
        old,
        "not touched"
    );
    assert!(!RustCrates::file(&tree, &krate).exists(), "not copied");
    let other = CrateKey {
        key: "k2".to_string(),
        ..krate
    };
    assert!(
        RustCrates::cached(&tree, Some(&main), &other).is_none(),
        "another key"
    );
}

#[test]
fn split_and_merge_keep_every_document_once() {
    let plan = CratePlan {
        key: "k".to_string(),
        crates: vec![
            CrateKey {
                name: "root".to_string(),
                folder: ".".to_string(),
                key: "1".to_string(),
            },
            CrateKey {
                name: "app".to_string(),
                folder: "crates/app".to_string(),
                key: "2".to_string(),
            },
        ],
    };
    let mut index = scip::types::Index::new();
    index.metadata = Some(scip::types::Metadata::new()).into();
    for path in [
        "src/lib.rs",
        "crates/app/src/main.rs",
        "crates/app/build.rs",
    ] {
        let mut doc = scip::types::Document::new();
        doc.relative_path = path.to_string();
        index.documents.push(doc);
    }
    let members: Vec<&CrateKey> = plan.crates.iter().collect();
    let parts = RustCrates::split(index, &plan, &members);
    let paths = |index: &scip::types::Index| -> Vec<String> {
        index
            .documents
            .iter()
            .map(|d| d.relative_path.clone())
            .collect()
    };
    assert_eq!(paths(&parts[0].1), ["src/lib.rs"]);
    assert_eq!(
        paths(&parts[1].1),
        ["crates/app/src/main.rs", "crates/app/build.rs"]
    );
    let merged = RustCrates::merge(parts.into_iter().map(|(_, part)| part));
    assert_eq!(merged.documents.len(), 3);
    assert!(merged.metadata.is_some());
}
