use super::wire_parse::parse_map;
use super::*;

const TYPES: &str = r#"// Generated.
import type { Other } from './generated-x';

/**
 * A reply.
 */
export type Thread = { id: string,
/**
 * Doc comment.
 */
title: string | null, tags: Array<string>, status: Status, extra?: number, meta: { [key in string]?: number }, pair: [string, number], };

export type Status = "idle" | "working";

export type Approval = { "kind": "write", path: string, } | { "kind": "command", argv: Array<string>, };

export type SendBody = { text: string, mode?: Mode, };

export type Mode = "plan" | "act";

export type Shared = { a: string, };

export type UsesShared = { s: Shared, };

export type SendBodyWithShared = { s: Shared, };
"#;

fn snapshot(text: &str) -> WireSnapshot {
    WireSnapshot {
        sources: vec!["api/types.ts".into()],
        requests: vec!["*Body*".into()],
        defs: WireHelpers::with_directions(parse_map(text), &["*Body*".to_string()]),
    }
}

fn changes(old: &str, new: &str) -> Vec<(String, Bump, String)> {
    WireHelpers::diff(&snapshot(old), &snapshot(new))
        .into_iter()
        .map(|c| (c.path, c.bump, c.change))
        .collect()
}

#[test]
fn ts_rs_declarations_parse_to_json_schema() {
    let types = parse_map(TYPES);
    assert_eq!(types.len(), 8, "{types:?}");
    let thread = types["Thread"].to_json();
    assert_eq!(thread["properties"]["title"]["anyOf"][1]["type"], "null");
    assert_eq!(thread["properties"]["tags"]["items"]["type"], "string");
    assert_eq!(thread["properties"]["status"]["$ref"], "#/$defs/Status");
    assert_eq!(
        thread["properties"]["meta"]["additionalProperties"]["type"],
        "number"
    );
    assert_eq!(
        thread["properties"]["pair"]["prefixItems"][1]["type"],
        "number"
    );
    let required: Vec<&str> = thread["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(!required.contains(&"extra") && required.contains(&"id"));
    assert_eq!(types["Status"].to_json()["enum"][1], "working");
    assert_eq!(
        types["Approval"].to_json()["anyOf"][0]["properties"]["kind"]["const"],
        "write"
    );
}

#[test]
fn directions_follow_the_request_bodies() {
    let defs = snapshot(TYPES).defs;
    assert_eq!(defs["SendBody"].direction, Direction::Request);
    assert_eq!(defs["Mode"].direction, Direction::Request);
    assert_eq!(defs["Thread"].direction, Direction::Reply);
    assert_eq!(defs["Status"].direction, Direction::Reply);
    assert_eq!(defs["Shared"].direction, Direction::Both);
}

#[test]
fn snapshot_json_round_trips_and_is_byte_stable() {
    let dir = crate::scope::TestRepo::new("wire");
    let snap = snapshot(TYPES);
    WireHelpers::write(&dir, &snap).unwrap();
    let first = std::fs::read_to_string(dir.join(WIRE_FILE)).unwrap();
    let back = WireHelpers::read(&dir).unwrap().unwrap();
    assert_eq!(back, snap);
    WireHelpers::write(&dir, &back).unwrap();
    let second = std::fs::read_to_string(dir.join(WIRE_FILE)).unwrap();
    assert_eq!(first, second);
    assert!(first.contains("\"$schema\": \"https://json-schema.org/draft/2020-12/schema\""));
}

#[test]
fn current_reads_the_source_globs() {
    let dir = crate::scope::TestRepo::new("wire");
    std::fs::create_dir_all(dir.join("api")).unwrap();
    std::fs::write(dir.join("api/generated-a.ts"), "export type A = { x: B, };").unwrap();
    std::fs::write(dir.join("api/generated-b.ts"), "export type B = \"b\";").unwrap();
    std::fs::write(dir.join("api/other.ts"), "export type C = string;").unwrap();
    let sources = vec!["api/generated-*.ts".to_string()];
    let current = WireHelpers::current(&dir, &sources, &[]).unwrap();
    assert_eq!(current.defs.keys().collect::<Vec<_>>(), ["A", "B"]);
    let outside = WireHelpers::current(&dir, &["../x/*.ts".to_string()], &[]);
    assert!(outside.is_err());
}

#[test]
fn no_change_gives_no_diff() {
    assert!(changes(TYPES, TYPES).is_empty());
}

#[test]
fn reply_breaks_are_major_and_additions_minor() {
    let new = TYPES
        .replace("tags: Array<string>, ", "")
        .replace(
            "\"idle\" | \"working\"",
            "\"idle\" | \"working\" | \"done\"",
        )
        .replace("extra?: number,", "extra?: number, added: string,")
        .replace("id: string,", "id: string | null,");
    let found = changes(TYPES, &new);
    assert!(found.contains(&("Thread.tags".into(), Bump::Major, "field removed".into())));
    assert!(found.contains(&(
        "Status".into(),
        Bump::Major,
        "enum value \"done\" added".into()
    )));
    assert!(found.contains(&("Thread.id".into(), Bump::Major, "now nullable".into())));
    assert!(found.contains(&(
        "Thread.added".into(),
        Bump::Minor,
        "required field added".into()
    )));
}

#[test]
fn request_breaks_are_major_and_additions_minor() {
    let new = TYPES
        .replace("mode?: Mode,", "mode?: Mode, count: number, note?: string,")
        .replace("\"plan\" | \"act\"", "\"plan\"");
    let found = changes(TYPES, &new);
    assert!(found.contains(&(
        "SendBody.count".into(),
        Bump::Major,
        "required field added".into()
    )));
    assert!(found.contains(&(
        "SendBody.note".into(),
        Bump::Minor,
        "optional field added".into()
    )));
    assert!(found.contains(&(
        "Mode".into(),
        Bump::Major,
        "enum value \"act\" removed".into()
    )));
    // A request field the server drops: old clients still send it, which is fine.
    let dropped = changes(TYPES, &TYPES.replace("mode?: Mode, ", ""));
    assert!(dropped.contains(&("SendBody.mode".into(), Bump::Minor, "field removed".into())));
}

#[test]
fn tagged_variants_and_type_changes_are_classified() {
    let new = TYPES
        .replace(
            "| { \"kind\": \"command\", argv: Array<string>, }",
            "| { \"kind\": \"command\", argv: Array<number>, } | { \"kind\": \"mcp\", tool: string, }",
        )
        .replace("export type Shared = { a: string, };", "export type Shared = { a: number, };");
    let found = changes(TYPES, &new);
    assert!(found.contains(&(
        "Approval".into(),
        Bump::Major,
        "variant kind=mcp added".into()
    )));
    assert!(
        found
            .iter()
            .any(|(p, b, c)| p == "Approval[kind=command].argv[]"
                && *b == Bump::Major
                && c.starts_with("type changed"))
    );
    assert!(
        found
            .iter()
            .any(|(p, b, _)| p == "Shared.a" && *b == Bump::Major)
    );
    let removed = changes(
        TYPES,
        &TYPES.replace("export type Mode = \"plan\" | \"act\";", ""),
    );
    assert!(removed.contains(&("Mode".into(), Bump::Major, "type removed".into())));
}

#[test]
fn this_repo_generated_types_parse_without_fallbacks() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sources = vec!["apps/frontend/src/api/generated-*.ts".to_string()];
    let current = WireHelpers::current(&root, &sources, &["*Body".to_string()]).unwrap();
    assert!(current.defs.len() > 100, "{}", current.defs.len());
    let fallbacks: Vec<&String> = current
        .defs
        .iter()
        .filter(|(_, d)| matches!(d.schema, WireType::Other(_)))
        .map(|(n, _)| n)
        .collect();
    assert!(fallbacks.is_empty(), "not parsed: {fallbacks:?}");
    assert_eq!(current.defs["AgentSendBody"].direction, Direction::Request);
    // The checked-in snapshot reads back.
    if let Some(snapshot) = WireHelpers::read(&root).unwrap() {
        assert_eq!(snapshot.sources, sources);
    }
}
