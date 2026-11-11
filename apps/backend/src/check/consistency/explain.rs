//! The `--explain` pages of C0037 and C0039.

pub(in crate::check) const C0037: &str = r"C0037: spec lines that cannot all hold.

Stage 2 reads the specs as one formula and gives it to a SAT solver (`varisat`). Each line
that constrains dependencies is part of it:

  - `uses b` in `a`: `a` depends on `b` (an entry must be used, C0005), and `a` depends on
    no other component (C0004).
  - the root `layers` with the `layer` lines: no dependency from a lower layer to a higher
    one; `tag x never tag y` with the `tag` lines: no dependency from `x` to `y` (C0024).
  - `never b`: no chain of dependencies from `a` to `b`; `never direct b`: no direct one.
  - a flow step `->` or `=>`: the component of its start depends on the component of its
    end; `~> within n`: a chain of at most `n` dependencies (a call into an own child
    component is free). A step with a `generated` end adds nothing.
  - `uses crate:x` against `never effect e` (also `never transitive effect e`) or an
    `effects` list without `e`, when the root `effect e = …` names `x`.

When no code can satisfy all of them, the finding lists a minimal set of lines that
contradict each other: remove any one of them and the rest can hold. It needs no index,
so it fails before stage 3 runs. An `allow` for C0004, C0005, C0010, C0011 (a flow), C0022, C0023 or C0024
takes the line it covers out of the formula.

Why it matters: a contradictory spec cannot pass. Stage 3 would report one side of the
conflict, and a fix for it would break the other side.

Example:

    .connor.md:  layers app > domain
    a/.connor.md:  layer domain
                   uses b
    b/.connor.md:  layer app

    error[C0037]: contradictory spec: these lines cannot all hold: `.connor.md:3` `layers app > domain`; `a/.connor.md:3` `layer domain`; `a/.connor.md:4` `uses b`; `b/.connor.md:3` `layer app`
      --> a/.connor.md:4

Fix: remove or change one of the lines.

Suppress: you cannot suppress C0037. Change the spec.

Stage: 2 of 4 (intent). By default, `connor check` stops after the first stage with
findings; `connor check --all` runs every stage.
";

pub(in crate::check) const C0039: &str = r#"C0039: a `never` line that the root `layers` and `tag` rules already imply (a warning).

`never b` in `a` is redundant when no chain of dependencies that the root `layers` and
`tag x never tag y` rules allow leads from `a` to `b` (or to a component inside `b`).
`never direct b` is redundant when those rules forbid a direct dependency on `b`. Any such
dependency is already C0024. The SAT solver decides it in stage 2.

C0039 is a warning: it does not fail the check.

Why it matters: a rule stated twice must be changed twice. Keep the line only when it
says something the layers do not.

Example:

    .connor.md:  layers app > domain
    a/.connor.md:  layer domain
                   never b
    b/.connor.md:  layer app

    warning[C0039]: redundant `never b`: `b` (layer `app`) is above `a` (layer `domain`) in the root `layers`, so a dependency of `a` on it is already C0024
      --> a/.connor.md:4

Fix: remove the line.

Suppress: you can suppress this finding to keep the line as documentation. The target is
the folder of the `never` line:

    allow C0039 b reason "names the boundary for readers"

Stage: 2 of 4 (intent).
"#;
