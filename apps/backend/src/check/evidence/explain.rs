//! `--explain` pages for the statement codes: `holds` evidence (C0029, C0030) and the old
//! prose `spec` field (C0031).

pub(in crate::check) const C0029: &str = r#"C0029: a `holds` evidence line names no usable test.

A `holds "<statement>"` says what the component does; each indented `by` line names one
test that proves it:

    holds "Never overwrites an existing file"
      by apps/backend/src/init.tests::keeps_existing_file
      by apps/frontend/src/chart/claims.test.ts "draws no edge for a clean run"

A Rust test is `<folder>.<path>`: the folder is a component, the path is the test
function, qualified as far as needed (`tests::name`). A TypeScript (vitest) test is
`<file> "<title>"`, because vitest titles are strings, not symbols. Connor reports
C0029 for a `by` line when:

  - the name is unknown, or means more than one function (qualify it);
  - the function is not a test: it has no `#[test]` (or `#[tokio::test]`) attribute;
  - the test is `#[ignore]`d, or behind a `#[cfg(...)]` other than `cfg(test)`;
  - the file is not a test file, or no `it` / `test` call has that title, or the call
    is `it.skip`, `it.todo` or `it.fails`;
  - the test is outside the component: evidence must live in the component or a child.

Why it matters: a statement backed by a test that does not exist or does not run proves
nothing, and a renamed or deleted test must not leave a `holds` that looks proven.

Example:

    a/.connor.md:
      holds "A dry run writes nothing"
        by a.tests::dry_run_writes_nothing

    error[C0029]: `holds "A dry run writes nothing"`: `by a.tests::dry_run_writes_nothing` names no function `tests::dry_run_writes_nothing` in `a`
      --> a/.connor.md:7

Fix: name the test as it is in the code, remove `#[ignore]`, or move the test into the
component. If no test proves the statement yet, write it as
`unverified "<statement>" reason "<what is missing>"`. A statement that a structural
rule can express is that rule, not a `holds`: "No dependency on the check module" is
`never apps/backend/src/check`; "Pure: no I/O" is `effects none`.

This check does not run the tests: a usable `holds` has the verdict `unchecked`
(evidence not run) in the claims list.

Suppress: you cannot suppress C0029. Write `unverified … reason "…"` instead; the reason
is in the spec, where a reviewer sees it.

Stage: 4 of 4 (flows). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

pub(in crate::check) const C0030: &str = r#"C0030: a `holds` statement has no `by` line.

`holds "<statement>"` claims that the component keeps a behaviour, and its `by` lines
name the tests that prove it. Without a `by` line the statement is prose again.

Why it matters: every statement about a component must be either backed by evidence or
marked as not verified, so a reviewer can tell the two apart.

Example:

    a/.connor.md:
      holds "One run per thread at a time"

    error[C0030]: `holds "One run per thread at a time"` has no `by` line
      --> a/.connor.md:6

Fix: add one or more indented `by` lines (`by <folder>.<test>` for Rust,
`by <file> "<title>"` for vitest), or write the statement as
`unverified "<statement>" reason "<what is missing>"`.

Suppress: you cannot suppress C0030. Use `unverified` with a reason instead.

Stage: 2 of 4 (intent). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

pub(in crate::check) const C0031: &str = r#"C0031: a `.connor.jsonc` still has prose `spec` statements (warning).

The `spec` array of `.connor.jsonc` holds statements that nothing checks. They now
belong in the ```connor block of `.connor.md`: as `holds "<statement>"` with `by` lines
that name the tests that prove it, or as `unverified "<statement>" reason "<why>"`.
Connor still reads the field for one release; this warning does not fail the check.

Example:

    a/.connor.jsonc:  "spec": ["A dry run writes nothing"]

    warning[C0031]: `.connor.jsonc` has 1 prose `spec` statement(s); nothing checks them
      --> a/.connor.jsonc

Fix: run `connor spec migrate`. It adds each statement to the block as
`unverified "<statement>" reason "migrated, no evidence yet"` (in order, comments
kept) and removes `spec` from `.connor.jsonc`. Then turn each one into a `holds` with
evidence, a structural rule (`never`, `effects`), or prose in the Markdown part.

Suppress: you cannot suppress C0031. It is a warning and does not fail the check.

Stage: 1 of 4 (metadata). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;
