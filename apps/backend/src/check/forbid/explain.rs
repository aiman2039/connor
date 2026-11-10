//! The `--explain` page of C0035: a construct a `forbid` rule names.

pub(in crate::check) const C0035: &str = r#"C0035: the component's non-test Rust code has a construct its `forbid` line names.

A `.connor.md` line `forbid <rule>, <rule>` makes these machine-checked invariants of the
component's own Rust code (not its sub-components):

  - `forbid unsafe`: an `unsafe` block, `unsafe fn`, `unsafe impl` or `unsafe trait`.
  - `forbid panic`: `.unwrap()`, `.expect(…)`, `panic!`, `todo!`, `unimplemented!` and
    `unreachable!` (also inside the arguments of another macro, such as `format!`).
  - `forbid index`: direct indexing and slicing (`v[i]`, `&s[1..]`), which panics when
    out of range. It is its own rule, as it is common: turn it on separately.
  - `forbid blocking_in_async`: inside an `async fn`, an `async` block or an `async`
    closure, a `std::sync` lock guard (`let g = m.lock().unwrap();`, also `read()` /
    `write()`) that a later statement of the same block holds across `.await` (before
    `drop(g)`), and a blocking `std::fs::*` or `std::thread::sleep` call. A plain closure
    inside async code (`spawn_blocking(|| …)`) does not count.

Connor finds them with tree-sitter and runs no repo code. Test code does not count: a test
file (`tests/`, `*_test.rs`, a module declared `#[cfg(test)] mod x;`) and items under
`#[cfg(test)]` or `#[test]`. When the SCIP index has the file, it must reference the
standard library item (`std::fs`, `std::thread::sleep`, `std::sync::Mutex` / `RwLock`);
else a local `fs` module or a `tokio` lock would be a false finding. Without the index the
path in the code decides (`use` aliases are followed). TypeScript is not checked.

Why it matters: "no unsafe", "panic-free" and "no blocking in async" are invariants that
review misses one line at a time. A rule in the spec makes each new case a finding.

Example:

    a/.connor.md:
      ```connor
      component a
      forbid unsafe, panic
      ```

    a/src/lib.rs:
      pub fn port(text: &str) -> u16 {
          text.parse().unwrap()
      }

    error[C0035]: `forbid panic`: `.unwrap()` in non-test code
      --> a/src/lib.rs:2

Fix: return an error (`?`, `ok_or`, `let … else`), use `.get(i)` for indexing, drop a lock
guard before `.await` (or use `tokio::sync::Mutex`), and use `tokio::fs`,
`tokio::time::sleep` or `spawn_blocking` for blocking calls.

Suppress: you can suppress this finding, for a time only: the `allow` needs an `until`
date. The target is `<rule>:<file>` and covers every hit of that rule in the file:

    allow C0035 panic:a/src/lib.rs reason "parser rewrite in #812" until 2027-01-31

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;
