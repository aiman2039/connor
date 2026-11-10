use super::*;
use crate::scip::{ScipGraph, ScipSymbol};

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
    let api = ApiHelpers::surface(&graph(), &["src/a", "src/b"]);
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
    let before = ApiHelpers::surface(&graph(), &["src/a", "src/b"]);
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
    let api = ApiHelpers::surface(&graph(), &["src/a", "src/b"]);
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
        ApiHelpers::write(&dir, &ApiHelpers::surface(&graph(), folders)).unwrap();
        std::fs::read_to_string(dir.join(BASELINE_FILE)).unwrap()
    };
    let first = write(&["src/a", "src/b"]);
    assert_eq!(first, write(&["src/b", "src/a"]), "same code, same bytes");
}
