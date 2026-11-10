use serde_json::{Value, json};

use super::super::SharedState;
use super::super::tests::{call, repo};

/// `a` declares `uses c` but never uses it (C0005); `b` and `c` are components.
fn workspace() -> crate::scope::TestRepo {
    let root = repo();
    for name in ["a", "b", "c"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(
            root.join(name).join(".connor.jsonc"),
            format!("{{ \"title\": \"{name}\", \"oneLiner\": \"{name}\" }}"),
        )
        .unwrap();
    }
    std::fs::write(
        root.join("a/.connor.md"),
        "# A\n\nProse.\n\n```connor\ncomponent a\npurpose \"A\"\n# deps\nuses c  # later\n```\n",
    )
    .unwrap();
    root
}

fn findings(out: &Value) -> usize {
    out["diagnostics"].as_array().unwrap().len()
}

#[tokio::test]
async fn propose_returns_the_diff_and_writes_nothing() {
    let root = workspace();
    let before = std::fs::read_to_string(root.join("a/.connor.md")).unwrap();
    let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
    let body = json!({ "component": "a", "edits": [{ "kind": "add_never", "target": "b" }] });
    let (status, out) = call(state, "POST", "/api/spec/propose", Some(body)).await;
    assert_eq!(status, 200, "{out}");
    assert_eq!(out["file"], "a/.connor.md");
    assert!(
        out["diff"].as_str().unwrap().contains("+never b\n"),
        "{out}"
    );
    assert_eq!(out["tightens"], json!(["adds `never b`"]));
    assert_eq!(out["weakens"], json!([]));
    assert_eq!(
        std::fs::read_to_string(root.join("a/.connor.md")).unwrap(),
        before
    );
}

#[tokio::test]
async fn the_preview_count_is_the_count_after_apply() {
    let root = workspace();
    let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
    let (_, now) = call(state.clone(), "GET", "/api/check", None).await;
    let edits = json!([{ "kind": "remove_uses", "target": "c" }]);
    let (status, proposal) = call(
        state.clone(),
        "POST",
        "/api/spec/propose",
        Some(json!({ "component": "a", "edits": edits })),
    )
    .await;
    assert_eq!(status, 200, "{proposal}");
    assert_eq!(proposal["preview"]["before"], json!(findings(&now)));
    let removed = proposal["preview"]["removed"].as_array().unwrap();
    assert!(removed.iter().any(|f| f["code"] == "C0005"), "{proposal}");
    // Removing a `uses` makes the rules stricter.
    assert_eq!(proposal["weakens"], json!([]));
    assert_eq!(proposal["tightens"], json!(["removes `uses c`"]));
    let apply = json!({ "component": "a", "edits": edits, "base": proposal["base"] });
    let (status, applied) = call(
        state.clone(),
        "POST",
        "/api/spec/apply",
        Some(apply.clone()),
    )
    .await;
    assert_eq!(status, 200, "{applied}");
    let text = std::fs::read_to_string(root.join("a/.connor.md")).unwrap();
    assert_eq!(
        text,
        "# A\n\nProse.\n\n```connor\ncomponent a\npurpose \"A\"\n# deps\n```\n"
    );
    let (_, then) = call(state.clone(), "GET", "/api/check", None).await;
    assert_eq!(proposal["preview"]["after"], json!(findings(&then)));
    // The file changed since the proposal: a second apply is refused.
    let (status, _) = call(state, "POST", "/api/spec/apply", Some(apply)).await;
    assert_eq!(status, 409);
}

#[tokio::test]
async fn a_weakening_edit_says_weakens() {
    let root = workspace();
    let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
    let body = json!({ "component": "a", "edits": [{ "kind": "add_uses", "target": "b" }] });
    let (status, out) = call(state, "POST", "/api/spec/propose", Some(body)).await;
    assert_eq!(status, 200, "{out}");
    assert_eq!(out["weakens"], json!(["adds `uses b`"]));
}

#[tokio::test]
async fn bad_edits_and_missing_base_are_refused() {
    let root = workspace();
    let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
    let propose = |body: Value| call(state.clone(), "POST", "/api/spec/propose", Some(body));
    let (status, _) =
        propose(json!({ "component": "a", "edits": [{ "kind": "remove_never", "target": "zz" }] }))
            .await;
    assert_eq!(status, 400, "an edit that does not apply");
    let (status, _) =
        propose(json!({ "component": "b", "edits": [{ "kind": "add_never", "target": "a" }] }))
            .await;
    assert_eq!(status, 400, "no .connor.md");
    let (status, _) = propose(json!({ "component": "a", "edits": [] })).await;
    assert_eq!(status, 400, "no edits");
    let (status, _) = call(
        state.clone(),
        "POST",
        "/api/spec/apply",
        Some(json!({ "component": "a", "edits": [{ "kind": "add_never", "target": "b" }] })),
    )
    .await;
    assert_eq!(status, 400, "apply needs the reviewed base");
}
