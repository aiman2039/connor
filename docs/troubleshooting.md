# Troubleshooting

## Start with `connor doctor`

    $ connor doctor
    connor doctor: /home/me/shop
    ok    indexer rust: rust-analyzer at /home/me/.cargo/bin/rust-analyzer
    FAIL  indexer typescript (web): scip-typescript not found for web: web/node_modules is missing: `connor check` cannot verify this code (exit 2)
            fix: cd web && npm ci
             or: connor check --skip-index typescript   (skips this indexer on purpose)
    FAIL  sandbox: bwrap is installed, but AppArmor blocks unprivileged user namespaces (kernel.apparmor_restrict_unprivileged_userns=1, the Ubuntu 24.04 default)
            fix: sudo sysctl kernel.apparmor_restrict_unprivileged_userns=0
             or: add an AppArmor profile that gives bwrap `userns` (docs/troubleshooting.md)
    ok    git: git version 2.43.0
    warn  gh: /usr/bin/gh; not logged in: GitHub features are off (`connor chat --issue`, `/issue`, pull requests)
            fix: gh auth login
    ok    repo trust: trusted
    ok    settings: valid: /home/me/.connor/settings.jsonc
    ok    provider anthropic: ANTHROPIC_API_KEY is set
    not healthy: 5 ok, 1 warning(s), 2 failure(s)

One line per check, then its fixes: run the `fix:` line, or one of the `or:` lines.

| Check | `FAIL` when | `warn` when |
| --- | --- | --- |
| `indexer …` | `rust-analyzer` (a root `Cargo.toml`), `scip-typescript` (each TypeScript project), `scip-python` (each Python project) or `scip-go` (each Go module) is not found, by the lookup `connor check` uses; the Rust toolchain of a trusted repo has no `rust-src`, or `rustc` does not run | the indexer is skipped (`--skip-index`, `index.skip`) |
| `sandbox` | macOS has no `/usr/bin/sandbox-exec`; Linux has no `bwrap`, or `bwrap` cannot run (AppArmor or `kernel.unprivileged_userns_clone=0` blocks user namespaces) | `CONNOR_SANDBOX=off` |
| `git` | `git` is not on `PATH` | |
| `gh` | | `gh` is not found (`PATH`, `CONNOR_GH`), or has no token |
| `repo trust` | | the repo is not trusted |
| `settings` | a managed, user or local settings file is not valid JSONC | the root `.connor.jsonc` is not valid; `index.skip` names no indexer |
| `provider …`, `model` | `~/.connor/providers.jsonc` is not valid | a CLI or API instance is unavailable; no API key and no CLI instance at all |

Exit code: 0 when no check is `FAIL` (warnings may be left), 1 when one is, 2 when the
command could not run. `connor doctor --format json` prints
`{ root, healthy, checks: [{ group, name, status, detail, fix }] }` with `status` one of
`ok`, `warn`, `fail`.

`connor doctor` only looks: it searches `PATH`, reads files, asks `git` for its version,
`gh auth token` whether a token is set (no request is made and the token is dropped) and
a CLI adapter for its version. In a trusted repo with Rust code it asks `rustc` for its
sysroot, to look for `rust-src`; in a repo that is not trusted it does not. It writes no file, downloads nothing, asks nothing and
does not change the repo's trust. It prints the names of key variables, never a key. It
does not run an indexer, so a `rust-analyzer` that is only a rustup proxy without the
component shows as found; `connor check` then uses the pinned copy Connor fetched, or
names the fix (`rustup component add rust-analyzer`, `--fetch-tools`). An indexer Connor
fetched shows its pinned version and `(fetched by Connor)`. Unlike every other command, it also runs when a
settings file is not valid, and reports the file.

## `warning: … not found; its components are not indexed`

    warning: scip-typescript not found for web; its components are not indexed: web
      install one of:
        npm install -g @sourcegraph/scip-typescript
        cd web && npm install --save-dev @sourcegraph/scip-typescript
      or let Connor fetch a pinned copy:   connor check --fetch-tools
      or skip TypeScript indexing:         connor check --skip-index typescript
      until then the dependency, flow and expose rules of these components are unverified, not passing

An indexer is not installed, so Connor did not index the code it covers. The lines name
only what is missing, one fix per line, with the command you ran. To skip an indexer on
purpose, pass `--skip-index typescript`, `rust`, `python` or `go` (repeatable; `connor init`,
`connor check`), or set `{ "index": { "skip": "typescript" } }` in
`~/.connor/settings.jsonc`: nothing is asked or fetched, one `note:` line names the
components that are not indexed, and they stay unverified (never a pass). `connor init` and
`connor check` still run: the named components get no "declared but unused" finding, and
their `uses`, `never`, flow and `expose` claims are `unchecked`, never `proven`. `connor
check` then exits 2 when it has no error findings (1 when it has), and prints
`unverified: …` instead of `ok: …`. The turn gate pauses as unverified. `connor approve`
and `connor api` still fail: they would save facts from a partial index.

Bundled indexers: a release archive carries every indexer in `tools/` beside the
`connor` binary (`connor tools list` shows them as `(bundled)`, `connor doctor` as
`(bundled with connor)`), and Connor uses those before any other copy. If a bundled one
is missing or fails, reinstall the release (`scripts/install.sh`); the lines below are
then the fallback.

Pinned downloads (source builds, or a tool missing from the bundle): for each indexer Connor can fetch a pinned build into
`~/.connor/tools/<tool>/<version>/`: `rust-analyzer` (upstream release), `scip-typescript`
and `scip-python` (installed and run by a pinned Bun from lockfiles in the Connor repo, with
install scripts off: no Node, npm or Python), and `scip-go` (upstream release; none for
Intel macOS). Every archive is checked against its pinned sha256 and every npm package
against the lockfile's sha512 before anything is installed. In a terminal, `connor check`
and `connor init` ask once per tool; a no is remembered
(`~/.connor/tools/<tool>/declined-<version>`; delete it to be asked again). Without a
terminal (CI, `connor acp`, the turn gate) Connor never downloads unless
you said so: `--fetch-tools`, `{ "tools": { "fetch": "on" } }` in
`~/.connor/settings.jsonc` (`"off"`: never ask), or `connor tools install`. Only the user
file counts: no repo file can make Connor download. `connor tools list` shows what is
fetched; delete a tool's folder to fetch it again. The GitHub Action uses the indexers in
the release; `fetch-tools: true` also fetches into `~/.connor/tools` and caches it.

TypeScript: Connor looks for `scip-typescript` in `node_modules/.bin` of the project folder
or a parent folder in the repo, then on `PATH`, then the fetched copy (after the bundled
one, when the project has its `node_modules`). The repo's
`package.json` and `node_modules` are never changed. The fetched copy is used only when
the project has a `node_modules` (without it imports do not resolve; the warning then says
to run `npm ci`). Or add `@sourcegraph/scip-typescript` as a dev dependency.

Rust: Connor uses the `rust-analyzer` on `PATH` when `rust-analyzer --version` runs in the
repo (a rustup proxy without the component does not), else the fetched copy. Either way
the repo's toolchain (`rustc`, `cargo`) loads the standard library and dependencies. To
use your own:

    rustup component add rust-analyzer
    rust-analyzer --version

The toolchain also needs `rust-src`. Without it types and calls of `std` do not resolve:
effect rules would miss calls such as `std::net`, and C0013 would report changes nobody
made. So `connor check` then builds no Rust index: it reports the Rust code as not indexed
(exit 2, never a pass), and `connor doctor` shows `FAIL  indexer rust`:

    warning: the Rust toolchain has no rust-src (no `std` sources in …/lib/rustlib/src/rust/library), so `std` does not resolve; its components are not indexed: .
      install:
        rustup component add rust-src

Run that command in the repo (it changes the toolchain the repo uses), or list `rust-src`
in the `components` of `rust-toolchain.toml` for CI too. Without rustup, install your
distribution's rust-src package. The next run then builds the index: one made without the
sources is never reused.

Python: a Python project is an outermost folder with `pyproject.toml`, `setup.py`,
`setup.cfg` or `requirements.txt`; loose `.py` files outside one are not indexed. Connor
looks for `scip-python` on `PATH`, then the fetched copy. Or:

    npm install -g @sourcegraph/scip-python

Go: each folder with a `go.mod` is one module. Connor looks for `scip-go` on `PATH`, in
`~/go/bin`, then the fetched copy, and needs `go` on `PATH` (scip-go runs it; Connor
fetches scip-go only when `go` is there). Or:

    go install github.com/sourcegraph/scip-go/cmd/scip-go@latest

## `code index unavailable: …`

    error: code index unavailable: provider error: no SCIP symbols produced: rust-analyzer scip: ...

An installed indexer failed (or `connor approve` / `connor api` met a missing one). Exit
code 2 means the check could not run; it is not a finding. The message ends with the
indexer's own error.

## C0013 after an API change

    error[C0013]: breaking change (major) to the public API of `crates/core` since the approved baseline: 1 added, 0 removed, 1 changed; used by `crates/app`
      --> connor-api.json

You removed a `pub` item or changed its signature. Review it, then approve it and commit
the baseline with the change (a warning C0020, for added items or an unstable component,
needs the same steps):

    connor api diff
    connor api snapshot
    git add connor-api.json

If the change is not intended, restore the old API. While a change is in progress you can
add `allow C0013 <component> reason "…"` to that component's `.connor.md`.

## The check stops at stage 1

By default `connor check` reports only the first stage with findings. Fix those, or run
`connor check --all` to see everything.

## Worktree remove refused

    error: worktree '.connor-state/worktrees/fae9095922ca' has uncommitted changes; commit them, or remove with force to discard them

Look at the changes first, then commit them in the worktree or discard them:

    connor chat --diff fae9095922ca
    connor chat --remove-worktree fae9095922ca --force

The branch `connor/<id>` stays. Delete it with `git branch -D connor/<id>` when you no
longer need it.

## The agent does not see my `.connor.jsonc` change

Threads work in a worktree made from `HEAD` when the thread starts. Commit the change,
then start a new thread (or use `--no-worktree`).

Connor tells you: when a thread gets a worktree and the main checkout has uncommitted
`.connor.md` or `.connor.jsonc` changes (new and deleted files count), the thread shows
one notice at its first run, in `connor chat` and `connor tui`, and keeps it
in its log:

    Warning: the main checkout has uncommitted spec changes, and this thread's worktree does not have them (it starts from commit 80f81b24f375): `apps/api/.connor.md`, `.connor.jsonc`. The agent, the turn gate and `connor check` in this thread use the committed specs. To use the changes, commit them in the main checkout and start a new thread, or start the thread without a worktree (`--no-worktree`).

Connor does not copy the changes into the worktree and does not commit them for you.

## `a model is required for the openrouter provider`

OpenAI and OpenRouter have no default model. Pass `--model`, or set both `CONNOR_PROVIDER`
and `CONNOR_MODEL` (`CONNOR_MODEL` applies only to the provider in `CONNOR_PROVIDER`).

## `environment variable ANTHROPIC_API_KEY is not set`

Set the key for the provider you use (see [agent.md](agent.md#providers)). `connor check`,
`connor init`, `connor api` and `connor spec` need no key. `connor chat` and `connor tui`
check the key before they create a thread or a worktree, so a missing key leaves nothing
behind.

## "repo is not trusted"

Connor runs no code from a repo until you trust it. Run `connor check` in a terminal and
answer `y`. In CI or a script, pass `--trust` or set `CONNOR_TRUST_REPO=1`.

## Commands run without a sandbox (Linux)

Install bubblewrap (`bwrap`). Without it, agent commands run unsandboxed.

Connor also runs `bwrap` once at startup. On Ubuntu 24.04, AppArmor can block unprivileged
user namespaces, so `bwrap` is installed but cannot run, and Connor reports no sandbox. To
allow it, add an AppArmor profile for `bwrap`, or as root run
`sysctl kernel.apparmor_restrict_unprivileged_userns=0`. `connor doctor` says which of
these is the cause.
