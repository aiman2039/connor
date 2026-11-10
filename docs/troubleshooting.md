# Troubleshooting

## `code index unavailable: … rust-analyzer …`

    error: code index unavailable: provider error: no SCIP symbols produced: rust-analyzer scip: ...; install rust-analyzer (`rustup component add rust-analyzer`) and run `npm install` in the frontend

`connor check`, `connor init` and the chart need `rust-analyzer` for Rust code. Install it
for the repo's toolchain, from the repo root:

    rustup component add rust-analyzer
    rust-analyzer --version

Exit code 2 means the check could not run; it is not a finding.

## `scip-typescript not found`

    error: code index unavailable: scip-typescript not found for `apps/frontend`; run `npm install` there (with `@sourcegraph/scip-typescript` as a dev dependency) or install it globally; ...

Each TypeScript project needs `scip-typescript`. Connor looks for
`node_modules/.bin/scip-typescript` in the project folder or a parent folder in the repo,
then on `PATH`. In this repo:

    cd apps/frontend && npm ci

In your repo, add `@sourcegraph/scip-typescript` as a dev dependency and run `npm install`.

## 401: missing or wrong session token

    {"error":"missing or wrong session token; open the URL the server printed"}

`connor serve` makes a new token on every start. Open the full URL it printed
(`http://127.0.0.1:3001/?token=…`), not just `http://127.0.0.1:3001/`. After a restart,
open the new URL. For scripts, send the header `x-connor-token: <token>`, or start the
server with `CONNOR_TOKEN=<value>`.

## "Backend unreachable or restarting"

The web UI shows this when the API does not answer (a 5xx with an empty body, or a network
error).

- `connor serve` stopped: start it again and open the new URL.
- With `scripts/run_local.sh`, cargo-watch rebuilds the backend after each Rust change.
  Wait for the rebuild to finish, then retry.
- Port in use: `connor serve --port 4000`.

## "The Connor web UI is not built"

The binary was built without the UI (for example with plain `cargo build`). Build with
`scripts/release.sh`, which builds `apps/frontend` first.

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
`sysctl kernel.apparmor_restrict_unprivileged_userns=0`.
