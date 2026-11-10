use super::*;
use crate::scip::{ScipGraph, ScipRef, ScipSymbol};

fn symbol(file: &str, symbol: &str, kind: &str, signature: &str) -> ScipSymbol {
    let name = symbol
        .trim_end_matches(['#', '.', '/', '(', ')'])
        .rsplit(['#', '/', '.', ']'])
        .next()
        .unwrap()
        .to_string();
    ScipSymbol {
        symbol: format!("rust-analyzer cargo x 0.1.0 {symbol}"),
        id: symbol.to_string(),
        file: file.to_string(),
        line: 1,
        name,
        signature: signature.to_string(),
        kind: kind.to_string(),
        callable: false,
        test: false,
    }
}

/// The surface of [`graph`]. Its sources do not exist and it has no module symbols, so
/// every module counts as public.
fn surface(folders: &[&str]) -> ApiBaseline {
    ApiHelpers::surface(std::path::Path::new("no-sources"), &graph(), folders)
}

fn graph() -> ScipGraph {
    ScipGraph {
        symbols: vec![
            symbol(
                "src/a/mod.rs",
                "a/run().",
                "Function",
                "pub fn run()  ->\n u8",
            ),
            symbol("src/a/mod.rs", "a/hidden().", "Function", "fn hidden()"),
            symbol(
                "src/a/mod.rs",
                "a/krate().",
                "Function",
                "pub(crate) fn krate()",
            ),
            symbol("src/a/mod.rs", "a/up().", "Function", "pub(super) fn up()"),
            symbol("src/a/mod.rs", "a/Shape#", "Enum", "pub enum Shape"),
            symbol("src/a/mod.rs", "a/Shape#Dot#", "EnumMember", "Dot"),
            symbol("src/a/mod.rs", "a/Shape#Box#w.", "Field", "w: u8"),
            symbol(
                "src/a/mod.rs",
                "a/Shape#Box#",
                "EnumMember",
                "Box { w: u8 }",
            ),
            symbol("src/a/mod.rs", "a/Inner#", "Struct", "struct Inner"),
            symbol("src/a/mod.rs", "a/Inner#x.", "Field", "pub x: u8"),
            symbol(
                "src/a/mod.rs",
                "a/impl#[Inner]go().",
                "Method",
                "pub fn go(&self)",
            ),
            symbol("src/a/mod.rs", "a/Open#", "Struct", "pub struct Open"),
            symbol("src/a/mod.rs", "a/Open#y.", "Field", "pub y: u8"),
            symbol("src/a/mod.rs", "a/Open#z.", "Field", "z: u8"),
            symbol(
                "src/a/mod.rs",
                "a/impl#[Open]new().",
                "StaticMethod",
                "pub fn new() -> Self",
            ),
            symbol("src/a/mod.rs", "a/Sink#", "Trait", "pub trait Sink"),
            symbol(
                "src/a/mod.rs",
                "a/Sink#put().",
                "TraitMethod",
                "fn put(&self)",
            ),
            symbol(
                "src/b/mod.rs",
                "b/NAME.",
                "Constant",
                "pub const NAME: &str",
            ),
            symbol("other.rs", "other/f().", "Function", "pub fn f()"),
        ],
        ..ScipGraph::default()
    }
}

fn item(path: &str, kind: &str, name: &str, signature: &str) -> ApiItem {
    ApiItem {
        path: path.to_string(),
        kind: kind.to_string(),
        name: name.to_string(),
        signature: signature.to_string(),
    }
}

#[test]
fn surface_keeps_public_items_per_component() {
    let api = surface(&["src/a", "src/b"]);
    assert_eq!(
        api.components["src/a"],
        [
            item("x::a", "Enum", "Shape", "pub enum Shape"),
            item("x::a", "Function", "run", "pub fn run() -> u8"),
            item("x::a", "Struct", "Open", "pub struct Open"),
            item("x::a", "Trait", "Sink", "pub trait Sink"),
            item("x::a::Open", "Field", "y", "pub y: u8"),
            item("x::a::Open", "StaticMethod", "new", "pub fn new() -> Self"),
            item("x::a::Shape", "EnumMember", "Box", "Box { w: u8 }"),
            item("x::a::Shape", "EnumMember", "Dot", "Dot"),
            item("x::a::Shape::Box", "Field", "w", "w: u8"),
            item("x::a::Sink", "TraitMethod", "put", "fn put(&self)"),
        ]
    );
    assert_eq!(
        api.components["src/b"],
        [item("x::b", "Constant", "NAME", "pub const NAME: &str")]
    );
    assert_eq!(
        api.components.len(),
        2,
        "files outside components are skipped"
    );
}

#[test]
fn diff_reports_added_removed_and_changed() {
    let before = surface(&["src/a", "src/b"]);
    let mut after = before.clone();
    let a = after.components.get_mut("src/a").unwrap();
    a.retain(|i| i.name != "Dot");
    a.iter_mut().find(|i| i.name == "run").unwrap().signature = "pub fn run() -> u16".to_string();
    a.push(item("x::a", "Function", "fresh", "pub fn fresh()"));
    after.components.remove("src/b");
    let drift = ApiHelpers::diff(&before, &after);
    assert_eq!(drift.len(), 2);
    assert_eq!(drift[0].component, "src/a");
    assert_eq!(drift[0].summary(), "1 added, 1 removed, 1 changed");
    assert_eq!(drift[0].added[0].name, "fresh");
    assert_eq!(drift[0].removed[0].name, "Dot");
    assert_eq!(drift[0].changed[0].before, "pub fn run() -> u8");
    assert_eq!(drift[0].changed[0].after, "pub fn run() -> u16");
    assert_eq!(drift[1].summary(), "0 added, 1 removed, 0 changed");
    assert!(ApiHelpers::diff(&before, &before).is_empty());
}

#[test]
fn baseline_round_trips_and_rejects_other_versions() {
    let dir = crate::scope::TestRepo::new("api-test");
    assert_eq!(ApiHelpers::read(&dir).unwrap(), None);
    let api = surface(&["src/a", "src/b"]);
    ApiHelpers::write(&dir, &api).unwrap();
    let text = std::fs::read_to_string(dir.join(BASELINE_FILE)).unwrap();
    assert!(
        text.starts_with("{\n  \"v\": 1,\n  \"components\": {\n"),
        "{text}"
    );
    assert!(text.ends_with("}\n"));
    assert_eq!(ApiHelpers::read(&dir).unwrap(), Some(api));
    std::fs::write(dir.join(BASELINE_FILE), "{\"v\":2,\"components\":{}}").unwrap();
    let err = ApiHelpers::read(&dir).unwrap_err().to_string();
    assert!(err.contains("unsupported version 2"), "{err}");
}

#[test]
fn the_baseline_text_is_byte_stable() {
    let dir = crate::scope::TestRepo::new("api-stable");
    let write = |folders: &[&str]| {
        ApiHelpers::write(&dir, &surface(folders)).unwrap();
        std::fs::read_to_string(dir.join(BASELINE_FILE)).unwrap()
    };
    let first = write(&["src/a", "src/b"]);
    assert_eq!(first, write(&["src/b", "src/a"]), "same code, same bytes");
}

fn reference(from_file: &str, line: u32, to: &ScipSymbol) -> ScipRef {
    ScipRef {
        from_id: None,
        to_id: to.id.clone(),
        from_file: from_file.to_string(),
        to_file: to.file.clone(),
        line,
        callee_name: to.name.clone(),
        callee_signature: to.signature.clone(),
        callee_kind: to.kind.clone(),
        callee_callable: to.callable,
        from_test: false,
    }
}

const PRIVACY_LIB: &str = "\
mod hidden;
pub mod open;
pub use hidden::Shown;
pub use hidden::deep::*;
pub(crate) use hidden::secret;
mod same {
    pub fn inner() {}
    pub fn other() {}
}
pub use same::inner;
";

/// One crate `x`, all in the component `src`:
/// - `hidden` (private): `Shown` re-exported by name, `secret` by `pub(crate) use` only,
///   `deep` (a `pub mod`) re-exported by glob, `more` (private) with an `impl Shown`;
/// - `open` (public) with a private module `inner`;
/// - `same` (private, inline in `lib.rs`): `inner` re-exported from the same file.
fn privacy_graph() -> ScipGraph {
    let lib = "src/lib.rs";
    let hidden = "src/hidden.rs";
    let symbols = vec![
        symbol(lib, "crate/", "Module", "extern crate x"),
        symbol(hidden, "hidden/", "Module", "mod hidden"),
        symbol(hidden, "hidden/Shown#", "Struct", "pub struct Shown"),
        symbol(hidden, "hidden/Shown#x.", "Field", "pub x: u8"),
        symbol(hidden, "hidden/Kept#", "Struct", "pub struct Kept"),
        symbol(hidden, "hidden/secret().", "Function", "pub fn secret()"),
        symbol("src/hidden/more.rs", "hidden/more/", "Module", "mod more"),
        symbol(
            "src/hidden/more.rs",
            "hidden/more/impl#[Shown]go().",
            "Method",
            "pub fn go(&self)",
        ),
        symbol(
            "src/hidden/more.rs",
            "hidden/more/impl#[Kept]stay().",
            "Method",
            "pub fn stay(&self)",
        ),
        symbol(
            "src/hidden/deep.rs",
            "hidden/deep/",
            "Module",
            "pub mod deep",
        ),
        symbol(
            "src/hidden/deep.rs",
            "hidden/deep/far().",
            "Function",
            "pub fn far()",
        ),
        symbol("src/open/mod.rs", "open/", "Module", "pub mod open"),
        symbol(
            "src/open/mod.rs",
            "open/seen().",
            "Function",
            "pub fn seen()",
        ),
        symbol("src/open/inner.rs", "open/inner/", "Module", "mod inner"),
        symbol(
            "src/open/inner.rs",
            "open/inner/lost().",
            "Function",
            "pub fn lost()",
        ),
        ScipSymbol {
            line: 6,
            ..symbol(lib, "same/", "Module", "mod same")
        },
        ScipSymbol {
            line: 7,
            ..symbol(lib, "same/inner().", "Function", "pub fn inner()")
        },
        ScipSymbol {
            line: 8,
            ..symbol(lib, "same/other().", "Function", "pub fn other()")
        },
    ];
    let named = |id: &str| symbols.iter().find(|s| s.id == id).unwrap();
    let refs = vec![
        reference(lib, 3, named("hidden/")),
        reference(lib, 3, named("hidden/Shown#")),
        reference(lib, 4, named("hidden/")),
        reference(lib, 4, named("hidden/deep/")),
        reference(lib, 5, named("hidden/")),
        reference(lib, 5, named("hidden/secret().")),
    ];
    ScipGraph {
        symbols,
        refs,
        ..ScipGraph::default()
    }
}

#[test]
fn a_pub_item_in_a_private_module_is_public_only_when_re_exported() {
    let dir = crate::scope::TestRepo::new("api-privacy");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), PRIVACY_LIB).unwrap();
    let api = ApiHelpers::surface(&dir, &privacy_graph(), &["src"]);
    let names: Vec<String> = api.components["src"]
        .iter()
        .map(|i| format!("{}::{}", i.path, i.name))
        .collect();
    assert_eq!(
        names,
        [
            // `pub mod open`; the private `hidden`, `same` and `open::inner` are absent.
            "x::open",
            // `pub use hidden::Shown`: the type, its fields, and its methods from an
            // `impl` in another private module (`Kept::stay` is absent).
            "x::hidden::Shown",
            "x::hidden::Shown::x",
            // `pub use hidden::deep::*` re-exports the content of `deep`, not `deep`.
            "x::hidden::deep::far",
            "x::hidden::more::Shown::go",
            "x::open::seen",
            // `pub use same::inner`, resolved by its path (same file).
            "x::same::inner",
        ]
    );
    // Without the sources no `pub use` is known: only the public module tree is left.
    let bare = ApiHelpers::surface(
        std::path::Path::new("no-sources"),
        &privacy_graph(),
        &["src"],
    );
    let names: Vec<&str> = bare.components["src"]
        .iter()
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(names, ["open", "seen"]);
}

/// The same rule on a real rust-analyzer index.
#[test]
fn real_index_follows_module_privacy_and_pub_use() {
    let installed = std::process::Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !installed {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    let dir = crate::scope::TestRepo::new("api-privacy-real");
    for (path, content) in [
        (
            "Cargo.toml",
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
        ),
        (
            "src/lib.rs",
            "mod hidden;\npub mod open;\npub use hidden::{Shown, deep::*};\nmod same {\n    pub fn inner() {}\n    pub fn other() {}\n}\npub use same::inner;\n",
        ),
        (
            "src/hidden.rs",
            "pub mod deep;\nmod more;\npub struct Shown {\n    pub x: u8,\n}\npub struct Kept;\npub fn secret() {}\n",
        ),
        ("src/hidden/deep.rs", "pub fn far() {}\n"),
        (
            "src/hidden/more.rs",
            "use super::{Kept, Shown};\nimpl Shown {\n    pub fn go(&self) {}\n}\nimpl Kept {\n    pub fn stay(&self) {}\n}\n",
        ),
        ("src/open/mod.rs", "mod inner;\npub fn seen() {}\n"),
        ("src/open/inner.rs", "pub fn lost() {}\n"),
    ] {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let graph = crate::scip::ScipIndex::new().load(&dir).unwrap();
    let api = ApiHelpers::surface(&dir, &graph, &["src"]);
    let mut names: Vec<&str> = api.components["src"]
        .iter()
        .map(|i| i.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Shown", "far", "go", "inner", "open", "seen", "x"]);
}
