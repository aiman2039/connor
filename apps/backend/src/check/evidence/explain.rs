//! `--explain` pages for the statement codes: `holds` evidence (C0029, C0030) and the old
//! prose `spec` field (C0031).

use super::super::diagnostic::Code;

/// The `--explain` page of a statement code (C0029 to C0032).
pub(in crate::check) fn page(code: Code) -> &'static str {
    match code {
        Code::C0029 => C0029,
        Code::C0030 => C0030,
        Code::C0031 => C0031,
        _ => C0032,
    }
}

const C0029: &str = r#"C0029: a `holds` evidence line names no usable test.

A `holds "<statement>"` says what the component does; each indented `by` line names one
test that proves it:

    holds "Never overwrites an existing file"
      by apps/backend/src/init.tests::keeps_existing_file
      by apps/frontend/src/chart/claims.test.ts "draws no edge for a clean run"

A Rust test is `<folder>.<path>`: the folder is a component, the path is the test
function, qualified as far as needed (`tests::name`). A TypeScript (vitest) test is
`<file> "<title>"`, because vitest titles are strings, not symbols. A Kani harness is
`kani <folder>.<harness>`: a function with `#[kani::proof]`. Connor reports C0029 for a
`by` line when:

  - the name is unknown, or means more than one function (qualify it);
  - a `kani` harness has no `#[kani::proof]` attribute;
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

A plain `connor check` does not run the tests: a usable `holds` is `unchecked`
(evidence not run) unless a pass is cached; `--evidence` runs them (C0032 for a failure).

Suppress: you cannot suppress C0029. Write `unverified … reason "…"` instead; the reason
is in the spec, where a reviewer sees it.

Stage: 4 of 4 (flows). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0030: &str = r#"C0030: a `holds` statement has no `by` line.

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

const C0031: &str = r#"C0031: a `.connor.jsonc` still has prose `spec` statements (warning).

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

const C0032: &str = r#"C0032: a `holds` evidence test fails.

`connor check --evidence` runs the `by` tests of every `holds` statement (Rust tests with
`cargo test -p <package> -- --exact <path>`, one run per package; vitest tests with
`npx vitest run <file> -t <title>`; Kani harnesses with `cargo kani --harness <harness>`,
only when `cargo-kani` is installed, else `unchecked`) through the agent's sandbox: the repo is read-only
except `target` and the toolchain caches. A test that fails, is ignored or
does not build gives C0032 at its `by` line, with the end of its output. Every `by` test
that passes at the current code makes the statement `proven`; a test with no result is
`unchecked` (`evidence not run`). A pass is kept in `.connor-cache/evidence/`, which
sandboxed commands cannot write, while the
test, the toolchain files (`rust-toolchain.toml`, `Cargo.lock`, `package-lock.json`) and
the sources of the component and of the components it depends on are unchanged, so a
plain `connor check` shows it as `proven` without running anything. Evidence runs only in
a trusted repo.

The turn gate runs the evidence of the components a turn touched after the structural
check passes. A failing test blocks the turn like any new finding: the model is sent back
once, then the run pauses for the user (allow overrides).

Why it matters: a statement is only true while the test that proves it passes.

Example:

    a/.connor.md:
      holds "A dry run writes nothing"
        by a.tests::dry_run_writes_nothing

    error[C0032]: `holds "A dry run writes nothing"`: the test `fix::tests::dry_run_writes_nothing` fails
      --> a/.connor.md:7

Fix: change the code so the statement holds again. Changing the test that proves a
statement is a spec change: the agent asks for approval and names the statement.

Suppress: you cannot suppress C0032. If the statement is no longer true, change the spec:
remove the `holds` or write it as `unverified` (both are `Weakens:` in the approval).

Stage: 4 of 4 (flows). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;
