//! `--explain` pages for the coverage codes: an entry point in no flow (C0033) and a
//! component without a line a root `require` asks for (C0034).

pub(in crate::check) const C0033: &str = r#"C0033: an entry point is in no flow.

With the root `.connor.md` line `require flows for entries`, every entry point needs a
flow. An entry point is an HTTP route handler (each Axum `.route("/path", get(handler))`
whose handler is a function outside tests) or a symbol an `entry <folder>.<symbol>` line
names (a CLI command, a job). It is covered when a step of some flow names it, at
either end. A step that names a `never` folder of its flow's component covers nothing.

Why it matters: a flow says what the code does from the outside in. A route that no
flow names is behaviour the specs do not describe, so a new route lands without review.

Example:

    .connor.md (root):
      ```connor
      component .
      require flows for entries
      ```

    api/src/routes.rs:
      Router::new().route("/health", get(Self::health))

    error[C0033]: entry point `GET /health -> health` is in no flow
      --> api/src/routes.rs:1

Fix: add a flow whose first step starts at the handler:

    flow health
      api.Routes::health -> api.Status::read

Adoption: a repo with many routes turns the rule on with a baseline. Run
`connor check --update-coverage` once: it writes the gaps of today to
`connor-coverage.json`, and only new entry points fail from then on. A gap in the file
is not a finding; `connor check -v` still counts it. The other way is
`connor check --baseline <file>`, which fails only on new findings of every code.

Suppress: you can suppress this finding. Add the `allow` to the `.connor.md` of the
component that defines the handler. The target is the handler symbol:

    allow C0033 Routes::health reason "a probe, no behaviour to describe"

Stage: 4 of 4 (flows). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

pub(in crate::check) const C0034: &str = r#"C0034: a component has no line that a root `require` asks for.

The root `.connor.md` can ask every component (the root itself is exempt) for a line:

  - `require boundary`: a `never` line (a folder, `never crate:…`, `never effect …`);
  - `require layer`: a `layer` line, its own or one of a component above it;
  - `require expose`: an `expose` line, for each component that another component `uses`,
    not counting its own descendants and ancestors (an `expose` line does not limit them);
  - `require effects`: an `effects` line;
  - `require holds`: a `holds` or `unverified` line.

Why it matters: `connor check` is strict about what a spec says and silent about what it
leaves out. A new component with an empty spec passes every other rule.

Example:

    .connor.md (root):
      ```connor
      component .
      require boundary
      ```

    a/.connor.md:
      ```connor
      component a
      uses b
      ```

    error[C0034]: component `a` has no `never` line (a folder, a package or an effect); the root spec says `require boundary`
      --> a/.connor.md

Fix: add the line, for example `never apps/frontend` or `never effect net`.

Adoption: run `connor check --update-coverage` once when you turn a rule on. It writes
the gaps of today to `connor-coverage.json`; from then on only new gaps fail, and
`connor check -v` counts the coverage of each rule.

Suppress: you can suppress this finding. Add the `allow` to the component's
`.connor.md`. The target is the rule:

    allow C0034 boundary reason "a leaf with no dependencies to forbid"

Stage: 2 of 4 (intent). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;
