use super::*;
use crate::scip::ScipIndex;
use crate::scip::cache::IndexerKind;
use crate::scip::rust_crates_fixture::{
    APP_EDIT, BASE_EDIT, BASE_SURFACE_EDIT, rust_analyzer_available, take_last_members, workspace,
    workspace_only,
};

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

/// After a leaf edit only the leaf is re-indexed, and the merged index has the same
/// symbols and references as one whole-workspace `rust-analyzer scip .` run of the same
/// sources. A body-only edit of a dependency re-indexes it alone and gives the same index;
/// an edit of its public items re-indexes its dependents too. (`connor check` on both:
/// `check::rust_index_test`.)
#[test]
fn per_package_index_matches_a_full_workspace_index() {
    if !rust_analyzer_available() {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    let inc = workspace("inc");
    let cold = facts(&inc);
    assert_eq!(
        take_last_members(),
        ["app", "base", "mid"],
        "a cold build is one run"
    );
    assert!(!cold.0.is_empty());
    let before = crate_keys(&inc);

    std::fs::write(inc.join("app/src/lib.rs"), APP_EDIT).unwrap();
    let after = crate_keys(&inc);
    assert_ne!(after["app"], before["app"]);
    assert_eq!(after["mid"], before["mid"], "mid does not depend on app");
    assert_eq!(after["base"], before["base"]);
    let inc_facts = facts(&inc);
    assert_eq!(
        take_last_members(),
        ["app"],
        "a leaf edit re-indexes the leaf only"
    );

    let full = workspace("full");
    std::fs::write(full.join("app/src/lib.rs"), APP_EDIT).unwrap();
    workspace_only(true);
    let whole_facts = facts(&full);
    workspace_only(false);
    assert!(
        !IndexCacheHelpers::cache_root(&full)
            .join(CRATES_DIR)
            .exists(),
        "the full index ran as one workspace"
    );
    assert!(
        inc_facts.0.iter().any(|s| s.contains("base/build.rs")),
        "build.rs is indexed"
    );
    assert!(
        inc_facts
            .1
            .iter()
            .any(|r| r.contains("app/src/lib.rs") && r.contains("base")),
        "the new cross-crate reference"
    );
    assert_eq!(inc_facts.0, whole_facts.0, "symbols");
    assert_eq!(inc_facts.1, whole_facts.1, "references");

    // A body-only edit of the package every other depends on re-indexes it alone.
    std::fs::write(inc.join("base/src/lib.rs"), BASE_EDIT).unwrap();
    let body_facts = facts(&inc);
    assert_eq!(take_last_members(), ["base"], "the dependents are reused");
    std::fs::write(full.join("base/src/lib.rs"), BASE_EDIT).unwrap();
    workspace_only(true);
    let body_whole = facts(&full);
    workspace_only(false);
    assert_eq!(body_facts, body_whole, "a body-only edit");

    // A new public item changes the surface: the dependents re-index after it.
    std::fs::write(inc.join("base/src/lib.rs"), BASE_SURFACE_EDIT).unwrap();
    facts(&inc);
    assert_eq!(take_last_members(), ["app", "base", "mid"]);
    // Back to an earlier state: nothing re-indexes.
    std::fs::write(inc.join("base/src/lib.rs"), BASE_EDIT).unwrap();
    assert_eq!(facts(&inc), body_whole);
    assert!(take_last_members().is_empty(), "nothing re-indexed");
}

fn crate_key(name: &str, folder: &str, local: &str) -> CrateKey {
    CrateKey {
        name: name.to_string(),
        folder: folder.to_string(),
        key: local.to_string(),
        local: local.to_string(),
        deps: Vec::new(),
        files: Vec::new(),
    }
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
    let app = |sources: &SourceMap| -> CrateKey {
        let plan = RustCrates::keys(&packages, sources, "t");
        plan.crates.into_iter().find(|c| c.name == "app").unwrap()
    };
    let app_start = app(&sources);
    assert_eq!(app_start.deps, ["base"]);
    assert_eq!(app_start.files, ["crates/app/src/main.rs"]);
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
    assert_eq!(app(&sources).local, app_start.local, "not its own inputs");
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
    let krate = crate_key("app", "app", "k1");
    let mut index = scip::types::Index::new();
    index.metadata = Some(scip::types::Metadata::new()).into();
    let mut doc = scip::types::Document::new();
    doc.relative_path = "app/src/lib.rs".to_string();
    index.documents.push(doc);
    let file = RustCrates::file(&main, &krate, "d1");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, index.write_to_bytes().unwrap()).unwrap();
    std::fs::write(file.with_extension("surface"), "s1\nbase b1\n").unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    std::fs::File::options()
        .append(true)
        .open(&file)
        .unwrap()
        .set_modified(old)
        .unwrap();

    let found = RustCrates::cached(&tree, Some(&main), &krate, "d1").expect("reads main's index");
    assert_eq!(found.index.documents.len(), 1);
    assert_eq!(found.surface, "s1");
    let known = |surface: &str| BTreeMap::from([("base".to_string(), surface.to_string())]);
    assert!(RustCrates::may_hit(
        &tree,
        Some(&main),
        &krate,
        &BTreeMap::new()
    ));
    assert!(RustCrates::may_hit(
        &tree,
        Some(&main),
        &krate,
        &known("b1")
    ));
    assert!(
        !RustCrates::may_hit(&tree, Some(&main), &krate, &known("b2")),
        "made with another surface of base"
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().modified().unwrap(),
        old,
        "not touched"
    );
    assert!(
        !RustCrates::file(&tree, &krate, "d1").exists(),
        "not copied"
    );
    assert!(
        RustCrates::cached(&tree, Some(&main), &krate, "d2").is_none(),
        "other dependency surfaces"
    );
    let other = crate_key("app", "app", "k2");
    assert!(!RustCrates::may_hit(
        &tree,
        Some(&main),
        &other,
        &BTreeMap::new()
    ));
}

#[test]
fn split_and_merge_keep_every_document_once() {
    let plan = CratePlan {
        key: "k".to_string(),
        crates: vec![
            crate_key("root", ".", "1"),
            crate_key("app", "crates/app", "2"),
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
