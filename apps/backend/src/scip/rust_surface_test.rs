use super::*;

/// A document with a function definition named at `name` (line, start, end) whose item
/// spans `item` (start line, start col, end line, end col), as rust-analyzer writes it.
fn doc(defs: &[(&str, [i32; 3], [i32; 4])]) -> scip::types::Document {
    let mut doc = scip::types::Document::new();
    doc.relative_path = "src/lib.rs".to_string();
    doc.position_encoding = scip::types::PositionEncoding::UTF8CodeUnitOffsetFromLineStart.into();
    for (symbol, name, item) in defs {
        let mut occ = scip::types::Occurrence::new();
        occ.symbol = (*symbol).to_string();
        occ.symbol_roles = DEFINITION;
        occ.range = name.to_vec();
        occ.enclosing_range = item.to_vec();
        doc.occurrences.push(occ);
    }
    doc
}

fn hash(text: &str, doc: &scip::types::Document) -> String {
    let mut index = scip::types::Index::new();
    index.documents.push(doc.clone());
    let texts = BTreeMap::from([("src/lib.rs".to_string(), text.to_string())]);
    RustSurface::hash(&index, &texts)
}

const F: &str = "rust-analyzer cargo a 0.1.0 f().";

#[test]
fn a_function_body_is_left_out() {
    let text = "/// Doc.\npub fn f(x: u32) -> u32 {\n    x + 1\n}\npub const N: u32 = 5;\n";
    let d = doc(&[(F, [1, 7, 8], [0, 0, 3, 1])]);
    assert_eq!(
        RustSurface::without_bodies(text, &d),
        "/// Doc.\npub fn f(x: u32) -> u32 {}\npub const N: u32 = 5;\n"
    );
    let edited = "/// Doc.\npub fn f(x: u32) -> u32 {\n    let y = x * 2;\n    y + 1\n}\npub const N: u32 = 5;\n";
    let d2 = doc(&[(F, [1, 7, 8], [0, 0, 4, 1])]);
    assert_eq!(hash(text, &d), hash(edited, &d2), "a body-only edit");
    let value = text.replace("= 5", "= 6");
    assert_ne!(hash(text, &d), hash(&value, &d), "a const value");
    let signature = text.replace("x: u32)", "x: u64)");
    assert_ne!(hash(text, &d), hash(&signature, &d), "a signature");
}

#[test]
fn a_body_that_reaches_outside_is_kept() {
    for (text, item_end) in [
        ("pub fn f() {\n    impl Marker for X {}\n}\n", [2, 1]),
        ("pub fn f() {\n    macro_rules! m { () => {} }\n}\n", [2, 1]),
        ("pub const fn f() -> u32 {\n    1\n}\n", [2, 1]),
    ] {
        let name = text.find("f(").unwrap() as i32;
        let d = doc(&[(F, [0, name, name + 1], [0, 0, item_end[0], item_end[1]])]);
        assert_eq!(RustSurface::without_bodies(text, &d), text, "{text}");
    }
}

#[test]
fn doubtful_ranges_keep_the_text() {
    // Braces in a string unbalance the body.
    let text = "fn f() {\n    let _ = \"}\";\n}\n";
    let d = doc(&[(F, [0, 3, 4], [0, 0, 2, 1])]);
    assert_eq!(RustSurface::without_bodies(text, &d), text);
    // A declaration without a body.
    let text = "trait T {\n    fn f(&self);\n}\n";
    let d = doc(&[(F, [1, 7, 8], [1, 4, 1, 16])]);
    assert_eq!(RustSurface::without_bodies(text, &d), text);
    // Another encoding.
    let text = "fn f() {\n    1;\n}\n";
    let mut d = doc(&[(F, [0, 3, 4], [0, 0, 2, 1])]);
    assert_eq!(RustSurface::without_bodies(text, &d), "fn f() {}\n");
    d.position_encoding = scip::types::PositionEncoding::UTF16CodeUnitOffsetFromLineStart.into();
    assert_eq!(RustSurface::without_bodies(text, &d), text);
}

#[test]
fn a_nested_function_goes_with_its_outer_body() {
    let text = "fn f() {\n    fn g() {\n        2;\n    }\n    g();\n}\n";
    let g = "rust-analyzer cargo a 0.1.0 g().";
    let d = doc(&[(F, [0, 3, 4], [0, 0, 5, 1]), (g, [1, 7, 8], [1, 4, 3, 5])]);
    assert_eq!(RustSurface::without_bodies(text, &d), "fn f() {}\n");
}

#[test]
fn symbol_information_and_unindexed_files_count() {
    let text = "pub fn f() {}\n";
    let d = doc(&[]);
    let mut with_symbol = d.clone();
    let mut info = scip::types::SymbolInformation::new();
    info.symbol = F.to_string();
    with_symbol.symbols.push(info.clone());
    assert_ne!(hash(text, &d), hash(text, &with_symbol));
    let mut local = d.clone();
    info.symbol = "local 0".to_string();
    local.symbols.push(info);
    assert_eq!(hash(text, &d), hash(text, &local), "locals do not count");

    let index = scip::types::Index::new();
    let a = BTreeMap::from([("src/x.rs".to_string(), "fn a() { 1; }".to_string())]);
    let b = BTreeMap::from([("src/x.rs".to_string(), "fn a() { 2; }".to_string())]);
    assert_ne!(
        RustSurface::hash(&index, &a),
        RustSurface::hash(&index, &b),
        "a file without a document counts whole"
    );
}
