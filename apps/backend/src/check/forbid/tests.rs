use super::*;
use crate::check::{CheckHelpers, CheckMode, ClaimKind, Verdict};
use crate::scip::{ExternalRef, ScipIndex};
use crate::spec::SpecParser;

/// `(rule, line, what)` of every hit in `source`.
fn hits(source: &str) -> Vec<(&'static str, usize, String)> {
    RustScan::scan(source)
        .into_iter()
        .map(|h| (h.rule.text(), h.line, h.what))
        .collect()
}

fn lines(source: &str, rule: &str) -> Vec<usize> {
    hits(source)
        .into_iter()
        .filter(|(r, _, _)| *r == rule)
        .map(|(_, line, _)| line)
        .collect()
}

#[test]
fn unsafe_blocks_fns_impls_and_traits_are_found_outside_tests() {
    let source = "\
pub fn a() {
    unsafe { core::hint::unreachable_unchecked() }
}
pub unsafe fn b() {}
unsafe impl Send for X {}
unsafe trait T {}
impl X {
    pub const unsafe fn c(&self) {}
}
#[cfg(test)]
mod tests {
    fn t() { unsafe {} }
}
#[test]
fn u() { unsafe {} }
";
    assert_eq!(lines(source, "unsafe"), [2, 4, 5, 6, 8]);
    let what: Vec<String> = hits(source).into_iter().map(|(_, _, w)| w).collect();
    assert!(what.contains(&"`unsafe fn b`".to_string()), "{what:?}");
}

#[test]
fn panics_are_found_also_inside_macro_arguments() {
    let source = "\
pub fn a(x: Option<u8>, y: Result<u8, ()>) -> u8 {
    let v = x.unwrap();
    let w = y
        .expect(\"no\");
    let _ = x.unwrap_or(0) + x.unwrap_or_default();
    println!(\"{}\", x.unwrap());
    if v > w { panic!(\"big\") }
    todo!();
    unimplemented!();
    std::unreachable!()
}
#[cfg(test)]
mod tests {
    #[test]
    fn t() { None::<u8>.unwrap(); panic!(); }
}
";
    assert_eq!(lines(source, "panic"), [2, 4, 6, 7, 8, 9, 10]);
    assert!(lines(source, "index").is_empty());
}

#[test]
fn indexing_is_its_own_rule() {
    let source = "pub fn a(v: &[u8], s: &str) -> u8 {\n    let _ = &s[1..];\n    v[0]\n}\n";
    assert_eq!(lines(source, "index"), [2, 3]);
    assert!(lines(source, "panic").is_empty());
}

#[test]
fn blocking_std_calls_count_only_inside_async_code() {
    let source = "\
use std::fs::{self, File};
use std::thread::sleep;
use tokio::fs as tfs;
pub async fn a() {
    let _ = std::fs::read_to_string(\"x\");
    let _ = fs::write(\"x\", \"y\");
    let _ = File::open(\"x\");
    sleep(std::time::Duration::from_secs(1));
    std::thread::sleep(std::time::Duration::from_secs(1));
    let _ = tfs::read(\"x\").await;
    let _ = tokio::task::spawn_blocking(|| std::fs::read(\"x\")).await;
}
pub fn sync_code() {
    let _ = std::fs::read(\"x\");
}
pub fn spawns() {
    let _ = async { std::fs::read(\"x\") };
}
";
    assert_eq!(
        lines(source, "blocking_in_async"),
        [5, 6, 7, 8, 9, 17],
        "{:?}",
        hits(source)
    );
    let what: Vec<String> = hits(source).into_iter().map(|(_, _, w)| w).collect();
    assert!(
        what.contains(&"blocking `std::fs::File::open` inside `async fn a`".to_string()),
        "{what:?}"
    );
}

#[test]
fn a_lock_guard_held_across_await_is_found_and_a_dropped_one_is_not() {
    let source = "\
pub async fn held(m: &std::sync::Mutex<u8>) {
    let guard = m.lock().unwrap();
    tick().await;
    drop(guard);
}
pub async fn dropped(m: &std::sync::Mutex<u8>) {
    let guard = m.lock().unwrap();
    drop(guard);
    tick().await;
}
pub async fn scoped(m: &std::sync::Mutex<u8>) {
    {
        let _value = *m.lock().unwrap();
    }
    let copy = m.lock().unwrap().clone();
    tick().await;
}
pub async fn awaited(m: &tokio::sync::Mutex<u8>) {
    let guard = m.lock().await;
    tick().await;
}
pub fn not_async(m: &std::sync::Mutex<u8>) {
    let guard = m.lock().unwrap();
    later().await;
}
";
    let found: Vec<(usize, String)> = hits(source)
        .into_iter()
        .filter(|(r, _, _)| *r == "blocking_in_async")
        .map(|(_, l, w)| (l, w))
        .collect();
    assert_eq!(
        found,
        [(
            2,
            "lock guard `guard` held across `.await` (line 3) inside `async fn held`".to_string()
        )]
    );
}

#[test]
fn a_file_level_test_attribute_skips_the_file() {
    assert!(hits("#![cfg(test)]\nfn a() { None::<u8>.unwrap(); }\n").is_empty());
}

fn component(folder: &str, dsl: &str) -> Component {
    Component {
        folder: folder.to_string(),
        meta: Some(crate::scope::ConnorFolderMeta::default()),
        spec: Some(SpecParser::parse_dsl(dsl, folder).unwrap()),
    }
}

fn repo(files: &[(&str, &str)]) -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new("forbid");
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

fn external(file: &str, path: &[&str]) -> ExternalRef {
    ExternalRef {
        from_file: file.to_string(),
        manager: "cargo".to_string(),
        package: "std".to_string(),
        path: path.iter().map(ToString::to_string).collect(),
        from_test: false,
        line: 1,
    }
}

#[test]
fn findings_cover_owned_non_test_files_and_the_index_confirms_std_locks() {
    const LOCK: &str =
        "pub async fn a(m: &M) {\n    let g = m.lock().unwrap();\n    t().await;\n}\n";
    let dir = repo(&[
        ("a/src/lib.rs", LOCK),
        ("a/src/tests.rs", "fn t() { None::<u8>.unwrap(); }\n"),
        ("a/sub/lib.rs", "fn s() { None::<u8>.unwrap(); }\n"),
    ]);
    let components = [
        component("a", "component a\nforbid panic, blocking_in_async"),
        component("a/sub", "component a/sub"),
    ];
    let folders = ["a", "a/sub"];
    let check = |graph: &ScipGraph| -> Vec<(String, Option<usize>, String)> {
        ForbidHelpers::check(&ForbidCheck {
            workspace_root: &dir,
            components: &components,
            folders: &folders,
            graph,
        })
        .into_iter()
        .map(|d| (d.file, d.line, d.target.unwrap_or_default()))
        .collect()
    };
    let unindexed = ScipGraph::default();
    assert_eq!(
        check(&unindexed),
        [
            (
                "a/src/lib.rs".to_string(),
                Some(2),
                "blocking_in_async:a/src/lib.rs".to_string()
            ),
            (
                "a/src/lib.rs".to_string(),
                Some(2),
                "panic:a/src/lib.rs".to_string()
            ),
        ],
        "test files and sub-components do not count"
    );
    let tokio_lock = ScipGraph {
        externals: vec![external("a/src/lib.rs", &["fmt", "Display"])],
        ..ScipGraph::default()
    };
    assert_eq!(check(&tokio_lock).len(), 1, "the index shows no std lock");
    let std_lock = ScipGraph {
        externals: vec![external(
            "a/src/lib.rs",
            &["sync", "poison", "mutex", "Mutex", "lock"],
        )],
        ..ScipGraph::default()
    };
    assert_eq!(check(&std_lock).len(), 2);
}

fn write_component(dir: &Path, folder: &str, dsl: &str) {
    let base = dir.join(folder);
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(
        base.join(".connor.jsonc"),
        "{ \"title\": \"T\", \"oneLiner\": \"O\" }\n",
    )
    .unwrap();
    std::fs::write(
        base.join(".connor.md"),
        format!("# T\n\n```connor\n{dsl}\n```\n"),
    )
    .unwrap();
}

#[test]
fn a_forbid_rule_is_a_claim_that_an_expiring_allow_can_except() {
    // No manifest: no indexer runs.
    let dir = repo(&[(
        "a/lib.rs",
        "pub fn a(x: Option<u8>) -> u8 {\n    x.unwrap()\n}\npub fn b() {\n    unsafe {}\n}\n",
    )]);
    write_component(&dir, ".", "component .");
    write_component(&dir, "a", "component a\nforbid panic, unsafe, index");
    let run = || CheckHelpers::run(&dir, &ScipIndex::new(), CheckMode::AllStages).unwrap();
    let report = run();
    let found: Vec<(Code, &str, Option<usize>)> = report
        .diagnostics
        .iter()
        .filter(|d| d.code == Code::C0035)
        .map(|d| (d.code, d.file.as_str(), d.line))
        .collect();
    assert_eq!(
        found,
        [
            (Code::C0035, "a/lib.rs", Some(2)),
            (Code::C0035, "a/lib.rs", Some(5))
        ]
    );
    let verdict = |report: &crate::check::CheckReport, label: &str| {
        let claim = report
            .claims
            .iter()
            .find(|c| c.kind == ClaimKind::Forbid && c.label == label)
            .unwrap();
        (
            claim.verdict.name(),
            claim.witness.len(),
            claim.detail.clone(),
        )
    };
    let (state, witness, detail) = verdict(&report, "forbid panic");
    assert_eq!((state, witness), ("violated", 1));
    assert!(
        detail
            .unwrap()
            .starts_with("a/lib.rs:2 `forbid panic`: `.unwrap()`"),
        "file:line first"
    );
    assert_eq!(verdict(&report, "forbid index").0, "proven");

    write_component(
        &dir,
        "a",
        "component a\nforbid panic, unsafe, index\nallow C0035 panic:a/lib.rs reason \"old parser\"",
    );
    let report = run();
    assert!(
        report.diagnostics.iter().any(|d| d.code == Code::C0006
            && d.message
                .contains("an exception to a `forbid` rule must end")),
        "an allow without `until` is invalid"
    );

    write_component(
        &dir,
        "a",
        "component a\nforbid panic, unsafe, index\nallow C0035 panic:a/lib.rs reason \"old parser\" until 2999-01-01",
    );
    let report = run();
    assert!(matches!(
        report
            .claims
            .iter()
            .find(|c| c.label == "forbid panic")
            .map(|c| &c.verdict),
        Some(Verdict::Excepted { .. })
    ));
    assert_eq!(verdict(&report, "forbid unsafe").0, "violated");
}

/// Lines of the hits of `rule` in TypeScript (TSX) `source`.
fn ts_lines(source: &str, rule: &str) -> Vec<usize> {
    TsScan::scan(source, true)
        .into_iter()
        .filter(|h| h.rule.text() == rule)
        .map(|h| h.line)
        .collect()
}

#[test]
fn typescript_unsafe_is_any_ts_pragmas_and_eval() {
    let source = "\
export function a(x: any): unknown {
  // @ts-ignore
  const y = x as any;
  /* @ts-expect-error old api */
  return eval(\"1\") + new Function(\"return 1\")() + y;
}
export const b = (x: unknown) => x as string;
const anyText = \"any\";
";
    assert_eq!(ts_lines(source, "unsafe"), [1, 2, 3, 4, 5, 5]);
    assert_eq!(TsScan::scan("// @ts-nocheck\n", false).len(), 1);
}

#[test]
fn typescript_panic_is_a_throw_outside_try_and_a_non_null_assertion() {
    let source = "\
export function a(x?: string): string {
  if (!x) throw new Error(\"no\");
  try {
    if (x === \"\") throw new Error(\"empty\");
    const f = () => { throw new Error(\"inner\"); };
    f();
  } catch (e) {
    throw e;
  }
  return x!.trim() + document.getElementById(\"r\")!.id;
}
let late!: string;
if (import.meta.vitest) {
  throw new Error(\"in-source test\");
}
";
    assert_eq!(ts_lines(source, "panic"), [2, 5, 8, 10, 10]);
    assert!(
        ts_lines(source, "index").is_empty(),
        "no index rule in TypeScript"
    );
}

#[test]
fn typescript_blocking_in_async_is_a_sync_node_call_in_async_code() {
    let source = "\
import fs, { readFileSync as read } from \"node:fs\";
import * as cp from \"child_process\";
const { writeFileSync } = require(\"fs\");
import { readFileSync as local } from \"./fs\";
export async function load(): Promise<string> {
  fs.existsSync(\"x\");
  writeFileSync(\"x\", \"y\");
  cp.execSync(\"ls\");
  local(\"x\");
  await fs.promises.readFile(\"x\");
  [1].map(() => fs.readFileSync(\"x\"));
  return read(\"x\", \"utf8\");
}
export function sync(): string {
  return fs.readFileSync(\"x\", \"utf8\");
}
export const run = async () => fs.statSync(\"x\");
class C { async m() { cp.spawnSync(\"ls\"); } }
";
    let hits = TsScan::scan(source, false);
    let found: Vec<(usize, &str)> = hits
        .iter()
        .filter(|h| h.rule == ForbidRule::BlockingInAsync)
        .map(|h| (h.line, h.what.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            (6, "blocking `fs.existsSync` inside `async` function `load`"),
            (
                7,
                "blocking `fs.writeFileSync` inside `async` function `load`"
            ),
            (
                8,
                "blocking `child_process.execSync` inside `async` function `load`"
            ),
            (
                12,
                "blocking `fs.readFileSync` inside `async` function `load`"
            ),
            (
                17,
                "blocking `fs.statSync` inside an `async` arrow function"
            ),
            (
                18,
                "blocking `child_process.spawnSync` inside `async` function `m`"
            ),
        ]
    );
}

#[test]
fn typescript_test_and_declaration_files_do_not_count_and_the_index_confirms_node() {
    const SOURCE: &str = "import fs from \"fs\";\nexport async function a(x?: string) {\n  fs.readFileSync(x!);\n}\n";
    let dir = repo(&[
        ("web/src/a.ts", SOURCE),
        ("web/src/a.test.ts", SOURCE),
        ("web/src/__tests__/b.tsx", SOURCE),
        ("web/src/types.d.ts", "declare const x: any;\n"),
    ]);
    let components = [component(
        "web",
        "component web\nforbid panic, unsafe, blocking_in_async",
    )];
    let folders = ["web"];
    let check = |graph: &ScipGraph| -> Vec<(String, Option<usize>, String)> {
        ForbidHelpers::check(&ForbidCheck {
            workspace_root: &dir,
            components: &components,
            folders: &folders,
            graph,
        })
        .into_iter()
        .map(|d| (d.file, d.line, d.target.unwrap_or_default()))
        .collect()
    };
    assert_eq!(
        check(&ScipGraph::default()),
        [
            (
                "web/src/a.ts".to_string(),
                Some(3),
                "blocking_in_async:web/src/a.ts".to_string()
            ),
            (
                "web/src/a.ts".to_string(),
                Some(3),
                "panic:web/src/a.ts".to_string()
            ),
        ]
    );
    let node = |path: &[&str]| ScipGraph {
        externals: vec![ExternalRef {
            manager: "npm".to_string(),
            package: "@types/node".to_string(),
            ..external("web/src/a.ts", path)
        }],
        ..ScipGraph::default()
    };
    assert_eq!(check(&node(&["fs.d.ts", "fs", "readFileSync"])).len(), 2);
    assert_eq!(
        check(&node(&["fs.d.ts", "fs", "promises"])).len(),
        1,
        "the index has the file and no Node `*Sync` use: a local `fs`"
    );
}
