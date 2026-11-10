use super::fixture::{self, alpha, beta};
use super::*;

fn import(root: &Path, text: &str) -> RuntimeReport {
    RuntimeHelpers::import(ImportInput {
        workspace_root: root,
        reader: text.as_bytes(),
        max_bytes: MAX_TRACE_BYTES,
    })
    .unwrap()
}

fn expected() -> Vec<RuntimeEdge> {
    vec![RuntimeEdge {
        from: fixture::folder(alpha::FILE),
        to: fixture::folder(beta::FILE),
        // Two `inner` spans plus one bare `note` event inside `outer`.
        count: 3,
        examples: vec!["inner".to_string(), "outer".to_string()],
    }]
}

#[test]
fn spans_across_components_give_counted_edges() {
    let root = fixture::repo("files");
    let trace = fixture::capture(true, false);
    assert!(trace.contains("\"filename\""), "{trace}");
    let report = import(&root, &trace);
    assert_eq!(report.edges, expected());
    assert_eq!((report.records, report.unmapped, report.skipped), (5, 0, 0));
}

#[test]
fn new_span_records_count_each_span_once() {
    let root = fixture::repo("new");
    let trace = fixture::capture(true, true);
    let report = import(&root, &trace);
    assert_eq!(report.edges, expected());
    assert_eq!(report.records, 8, "5 events + 3 `new` records");
}

#[test]
fn target_maps_records_without_files() {
    let root = fixture::repo("target");
    let trace = fixture::capture(false, false);
    assert!(!trace.contains("\"filename\""), "{trace}");
    let report = import(&root, &trace);
    assert_eq!(report.edges, expected());
    assert_eq!(report.unmapped, 0);
}

#[test]
fn counts_unmapped_records_and_skips_bad_lines() {
    let root = fixture::repo("unmapped");
    let lines = [
        format!(
            r#"{{"fields":{{"message":"x"}},"target":"app","filename":"{}","spans":[{{"name":"outer"}}]}}"#,
            alpha::FILE
        ),
        r#"{"fields":{"message":"y"},"target":"hyper::proto","filename":"/home/u/.cargo/registry/src/hyper/lib.rs","spans":[{"name":"outer"},{"name":"poll"}]}"#.to_string(),
        "not json".to_string(),
        String::new(),
    ];
    let report = import(&root, &lines.join("\n"));
    assert_eq!(report.edges, []);
    assert_eq!((report.records, report.unmapped, report.skipped), (2, 1, 1));
}

#[test]
fn same_component_calls_give_no_edge() {
    let root = fixture::repo("same");
    let line = format!(
        r#"{{"fields":{{"message":"x"}},"target":"t","filename":"{}","spans":[{{"name":"a"}},{{"name":"b"}}]}}"#,
        alpha::FILE
    );
    let report = import(&root, &line);
    assert_eq!(report.edges, []);
    assert_eq!(report.records, 1);
}

#[test]
fn refuses_traces_over_the_cap() {
    let root = fixture::repo("cap");
    let trace = fixture::capture(true, false);
    let err = RuntimeHelpers::import(ImportInput {
        workspace_root: &root,
        reader: trace.as_bytes(),
        max_bytes: 100,
    })
    .unwrap_err();
    assert!(err.to_string().contains("larger than 1 MB"), "{err}");
}

#[test]
fn imports_repo_relative_files_only() {
    let root = fixture::repo("path");
    fixture::write(&root, "traces/run.jsonl", &fixture::capture(true, false));
    let report = RuntimeHelpers::import_path(&root, "traces/run.jsonl").unwrap();
    assert_eq!(report.edges, expected());
    for bad in ["../x.jsonl", "/etc/passwd", ""] {
        let err = RuntimeHelpers::import_path(&root, bad).unwrap_err();
        assert!(
            matches!(err, BackendError::InvalidPath { .. }),
            "{bad}: {err}"
        );
    }
    assert!(matches!(
        RuntimeHelpers::import_path(&root, "missing.jsonl"),
        Err(BackendError::NotFound { .. })
    ));
}

#[test]
fn the_same_trace_and_tree_give_the_same_report() {
    let root = fixture::repo("same");
    let trace = fixture::capture(true, false);
    let first = serde_json::to_string(&import(&root, &trace)).unwrap();
    let second = serde_json::to_string(&import(&root, &trace)).unwrap();
    assert_eq!(first, second);
}
