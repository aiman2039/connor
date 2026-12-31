use super::*;
use crate::agent::{AgentRunner, AgentThread};
use crate::scope::TestRepo;

/// Writes `<folder>/.connor.jsonc` and a `.connor.md` with `notes` above the block.
fn component(dir: &Path, folder: &str, meta: &str, notes: &str) {
    let path = if folder == "." {
        dir.to_path_buf()
    } else {
        dir.join(folder)
    };
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join(META_FILE), meta).unwrap();
    std::fs::write(
        path.join(SPEC_FILE),
        format!("{notes}\n\n```connor\ncomponent {folder}\n```\n"),
    )
    .unwrap();
}

fn section<'p>(pack: &'p ScopePack, name: &str) -> &'p str {
    let found = pack.sections.iter().find(|(n, _)| n == name);
    let Some((_, text)) = found else {
        panic!("no section {name}: {pack:?}");
    };
    text
}

fn repo(tag: &str) -> TestRepo {
    let dir = TestRepo::new(tag).canonical();
    component(
        &dir,
        ".",
        r#"// root
{
  "title": "Root",
  "oneLiner": "The whole repo.",
  "status": "approved",
  "rules": ["RULE_TEXT_ALREADY_SENT"],
  "hooks": [{"event": "pre_tool", "command": ["HOOK_COMMAND"]}],
  "mcp": {"gh": {"command": ["gh-mcp"], "env": {"GH_TOKEN": "MCP_SECRET_VALUE"}}},
  "apiToken": "TOP_LEVEL_SECRET"
}"#,
        "# Root notes\nROOT_PROSE",
    );
    component(
        &dir,
        "a",
        r#"{ "title": "A", "oneLiner": "Does a.", "paragraph": "A_PARAGRAPH" }"#,
        "# A\nA_PROSE",
    );
    component(
        &dir,
        "a/b",
        r#"{ "title": "B", "oneLiner": "Does b." }"#,
        "B",
    );
    component(
        &dir,
        "a/b/e",
        r#"{ "title": "E", "oneLiner": "Nested." }"#,
        "E",
    );
    component(&dir, "a/c/d", r#"{ "title": "D" }"#, "D");
    dir
}

#[test]
fn the_pack_holds_the_spec_chain_children_and_findings_of_the_scope() {
    let dir = repo("scope-pack-contents");
    let pack = ScopePack::build(&dir, "a", PackBudget::DEFAULT).unwrap();
    assert_eq!((pack.scope.as_str(), pack.component.as_str()), ("a", "a"));
    let names: Vec<&str> = pack.sections.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "about",
            "spec",
            "children",
            "edges",
            "public API",
            "findings"
        ]
    );

    let about = section(&pack, "about");
    assert!(about.contains("SCOPE CONTEXT PACK for `a`"), "{about}");
    assert!(
        about.contains("spec 3000, children 500, edges 800, API 600, findings 400"),
        "the defaults are stated: {about}"
    );
    assert!(about.contains("`scip_query`") && about.contains("`connor_check`"));

    let spec = section(&pack, "spec");
    for want in [
        "### a/.connor.jsonc",
        "\"paragraph\": \"A_PARAGRAPH\"",
        "### a/.connor.md",
        "A_PROSE",
        "component a",
        "### .connor.jsonc",
        "\"oneLiner\": \"The whole repo.\"",
        "\"status\": \"approved\"",
        "### .connor.md",
        "ROOT_PROSE",
    ] {
        assert!(spec.contains(want), "missing `{want}` in:\n{spec}");
    }
    let nearest = spec.find("### a/.connor.md").unwrap();
    assert!(
        nearest < spec.find("### .connor.md").unwrap(),
        "scope first"
    );
    assert!(
        !spec.contains("RULE_TEXT_ALREADY_SENT") && !spec.contains("HOOK_COMMAND"),
        "rules and hooks stay out: {spec}"
    );

    let children = section(&pack, "children");
    assert!(children.contains("- `a/b`: B: Does b."), "{children}");
    assert!(children.contains("- `a/c/d`: D"), "{children}");
    assert!(
        !children.contains("a/b/e"),
        "only direct children: {children}"
    );

    assert!(section(&pack, "edges").contains("No code index on disk"));
    let findings = section(&pack, "findings");
    assert!(findings.starts_with("FINDINGS of `a`"), "{findings}");
    assert!(findings.contains("run `connor_check`"), "{findings}");

    // A scope that is not a component itself gets the component that holds it.
    let pack = ScopePack::build(&dir, "a/c", PackBudget::DEFAULT).unwrap();
    assert_eq!(pack.component, "a");
    assert!(section(&pack, "children").contains("`a/c/d`"));
}

#[test]
fn a_repo_without_components_gets_no_pack() {
    let dir = TestRepo::new("scope-pack-none");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    assert!(ScopePack::build(&dir, "src", PackBudget::DEFAULT).is_none());
}

#[test]
fn each_section_keeps_to_its_budget_and_says_what_it_cut() {
    let dir = repo("scope-pack-budget");
    let long = (0..200)
        .map(|i| format!("LINE_{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    component(&dir, "a", r#"{ "title": "A" }"#, &long);
    for i in 0..30 {
        component(&dir, &format!("a/k{i:02}"), r#"{ "title": "K" }"#, "K");
    }
    let budget = PackBudget {
        spec: 120,
        children: 40,
        edges: 30,
        api: 30,
        findings: 400,
    };
    let pack = ScopePack::build(&dir, "a", budget).unwrap();
    let spec = section(&pack, "spec");
    assert!(spec.contains("LINE_0"), "{spec}");
    assert!(!spec.contains("LINE_199"), "{spec}");
    assert!(
        spec.contains("more lines of `a/.connor.md`; read them with `read_file`"),
        "{spec}"
    );
    assert!(
        spec.contains("left out: `.connor.jsonc` (") && spec.contains("over the budget"),
        "the root spec did not fit: {spec}"
    );
    let children = section(&pack, "children");
    assert!(children.starts_with("CHILD COMPONENTS (32):"), "{children}");
    assert!(
        children.contains("more children; use `list_dir` and `read_file`"),
        "{children}"
    );
    for (name, text) in &pack.sections[1..3] {
        let shown: u64 = text
            .lines()
            .filter(|l| !l.starts_with('…') && !l.starts_with("CHILD") && !l.starts_with("SPEC"))
            .map(|l| (l.chars().count() as u64 + 1).div_ceil(4))
            .sum();
        let cap = if name == "spec" { 120 } else { 40 };
        assert!(shown <= cap, "{name} uses {shown} > {cap}:\n{text}");
    }

    let items: Vec<(String, String, String, String)> = (0..50)
        .map(|i| {
            (
                "Function".to_string(),
                "crate::a".to_string(),
                format!("f{i}"),
                format!("pub fn f{i}()"),
            )
        })
        .collect();
    let api = ScopePack::api("a", &items, 30);
    assert!(api.starts_with("PUBLIC API of `a` (50 items):"), "{api}");
    assert!(api.contains("- pub fn f0()"), "{api}");
    assert!(
        api.contains("more items; use `scip_query` `definitions`"),
        "{api}"
    );
}

#[test]
fn edges_carry_evidence_and_mark_what_the_spec_does_not_declare() {
    let edge = |from: &str, to: &str, refs: usize| CodeEdge {
        from: from.into(),
        to: to.into(),
        file: format!("{from}/src/lib.rs"),
        line: Some(3),
        via: "calls `x()`".into(),
        refs,
    };
    let declared = vec![
        ("a".to_string(), vec!["b".to_string(), "d".to_string()]),
        ("b".to_string(), Vec::new()),
        ("c".to_string(), vec!["a".to_string()]),
        ("e".to_string(), Vec::new()),
    ];
    let code = [
        edge("a", "b", 4),
        edge("a", "e", 1),
        edge("c", "a", 1),
        edge("b", "a", 1),
    ];
    let text = ScopePack::edges(&declared, "a", &code, 800);
    for want in [
        "EDGES of `a` (2 out, 2 in;",
        "- uses `b`: calls `x()` at a/src/lib.rs:3 (+3 more refs)\n",
        "- uses `e`: calls `x()` at a/src/lib.rs:3 [not in spec]",
        "- uses `d`: declared in the spec, no reference in the index",
        "- used by `c`: calls `x()` at c/src/lib.rs:3\n",
        "- used by `b`: calls `x()` at b/src/lib.rs:3 [not in its spec]",
    ] {
        assert!(text.contains(want), "missing `{want}` in:\n{text}");
    }
    let boundary = ScopePack::boundary_lines("a", "b", &code);
    assert!(
        boundary.contains("- `a` uses `b`: calls `x()` at a/src/lib.rs:3 (+3 more refs)")
            && boundary.contains("- `b` uses `a`: calls `x()` at b/src/lib.rs:3"),
        "{boundary}"
    );
    assert!(
        !boundary.contains("`c`"),
        "only the two components: {boundary}"
    );
    assert!(ScopePack::boundary_lines("a", "d", &code).contains("none in the code index"));
    let cut = ScopePack::edges(&declared, "a", &code, 20);
    assert!(
        cut.contains("more edges; use `scip_query`"),
        "a cut list names the tool: {cut}"
    );
}

#[test]
fn secrets_and_files_outside_the_repo_never_reach_the_pack() {
    let dir = repo("scope-pack-secrets");
    let outside = TestRepo::new("scope-pack-outside").canonical();
    std::fs::write(outside.join("notes.md"), "OUTSIDE_MARKER").unwrap();
    std::fs::remove_file(dir.join("a/b/.connor.md")).unwrap();
    std::os::unix::fs::symlink(outside.join("notes.md"), dir.join("a/b/.connor.md")).unwrap();
    std::fs::create_dir_all(dir.join(".env.d/x")).unwrap();
    std::fs::write(dir.join(".env.d/x/.connor.md"), "ENV_MARKER").unwrap();

    let pack = ScopePack::build(&dir, "a/b", PackBudget::DEFAULT).unwrap();
    let text = pack.text();
    for secret in [
        "OUTSIDE_MARKER",
        "MCP_SECRET_VALUE",
        "TOP_LEVEL_SECRET",
        "apiToken",
    ] {
        assert!(!text.contains(secret), "`{secret}` leaked:\n{text}");
    }
    assert!(
        text.contains("`a/b/.connor.md`: points outside the repo, left out"),
        "{text}"
    );

    let pack = ScopePack::build(&dir, ".env.d/x", PackBudget::DEFAULT).unwrap();
    let text = pack.text();
    assert!(!text.contains("ENV_MARKER"), "{text}");
    assert!(
        text.contains("`.env.d/.connor.md`: a secret path, left out")
            || text.contains("`.env.d/x/.connor.md`: a secret path, left out"),
        "{text}"
    );
}

#[test]
fn the_system_prompt_keeps_the_pack_until_the_scope_or_its_spec_changes() {
    let dir = repo("scope-pack-prompt");
    let mut thread = AgentThread::new("t".into(), "a".into(), String::new());
    thread.scope_pack = ScopePack::build(&dir, "a", PackBudget::DEFAULT);
    let first = AgentRunner::preview(&dir, &thread, "hi");
    assert!(first.system.contains("A_PROSE"), "{}", first.system);
    assert_eq!(first.pack, thread.scope_pack.as_ref().unwrap().text());
    let packed: Vec<&str> = first
        .items
        .iter()
        .filter(|i| i.pack)
        .map(|i| i.source.as_str())
        .collect();
    assert_eq!(
        packed,
        [
            "pack: about",
            "pack: spec",
            "pack: children",
            "pack: edges",
            "pack: public API",
            "pack: findings"
        ]
    );
    assert!(first.items.iter().filter(|i| i.pack).all(|i| !i.rule));

    // No change: the prompt stays byte-identical (prompt cache).
    let again = AgentRunner::preview(&dir, &thread, "hi");
    assert_eq!(again.system, first.system);

    // The spec changes mid-thread: the pack is built again (#728).
    component(&dir, "a", r#"{ "title": "A" }"#, "CHANGED_PROSE");
    let changed = AgentRunner::preview(&dir, &thread, "hi");
    assert!(
        changed.system.contains("CHANGED_PROSE"),
        "{}",
        changed.system
    );

    // A new scope gets a new pack.
    thread.scope = "a/b".into();
    let moved = AgentRunner::preview(&dir, &thread, "hi");
    assert!(moved.system.contains("SCOPE CONTEXT PACK for `a/b`"));
    assert!(moved.system.contains("CHANGED_PROSE"), "{}", moved.system);
}

#[test]
fn a_child_summary_holds_the_dependency_restrictions_of_its_spec() {
    let dir = repo("scope-pack-child-rules");
    std::fs::write(
        dir.join("a/b/.connor.md"),
        "```connor\ncomponent a/b\nuses a\nnever a/c/d\nnever direct a/b/e\nnever crate:reqwest\nforbid unsafe, panic\n```\n",
    )
    .unwrap();
    let raw = std::fs::read_to_string(dir.join("a/b/.connor.md")).unwrap();
    let parsed = SpecParser::parse(&raw, "a/b");
    assert!(parsed.is_ok(), "{parsed:?}");
    let pack = ScopePack::build(&dir, "a", PackBudget::DEFAULT).unwrap();
    let children = section(&pack, "children");
    for want in [
        "- `a/b`: B: Does b. (must keep: ",
        "uses `a`",
        "never `a/c/d`",
        "never direct `a/b/e`",
        "never crate:reqwest",
        "forbid unsafe, panic",
    ] {
        assert!(children.contains(want), "missing `{want}` in:\n{children}");
    }
}

#[test]
fn local_rules_come_for_a_component_below_the_scope_only() {
    let dir = repo("scope-pack-local-rules");
    std::fs::create_dir_all(dir.join("a/b/src")).unwrap();
    std::fs::write(
        dir.join("a/b/AGENTS.md"),
        "B_RULE: do not import a/c from a/b.\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("a/b/.connor.md"),
        "```connor\ncomponent a/b\nnever a/c\n```\n",
    )
    .unwrap();
    let (component, text) = ScopePack::local_rules(&dir, ".", "a/b/src/x.rs").unwrap();
    assert_eq!(component, "a/b");
    for want in [
        "LOCAL RULES for component `a/b`",
        "B_RULE",
        "never a/c",
        "\"title\": \"B\"",
    ] {
        assert!(text.contains(want), "missing `{want}` in:\n{text}");
    }
    // A folder in the scope's own component needs no second copy; a child of the scope
    // does (the prompt holds the scope and its ancestors only).
    assert!(ScopePack::local_rules(&dir, "a/b", "a/b/src/x.rs").is_none());
    assert!(ScopePack::local_rules(&dir, "a", "a/b/src/x.rs").is_some());
    assert!(ScopePack::local_rules(&dir, "a/b", "a/c/d/y.rs").is_some());
    // No component there: nothing.
    assert!(ScopePack::local_rules(&dir, ".", "loose.rs").is_none());
}
