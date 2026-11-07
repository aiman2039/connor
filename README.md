# Connor

A scoped coding-agent harness. Each component folder declares what it is and what it
may depend on. `connor check` enforces that against the real code, and the agent works
inside one component at a time, asking before it writes outside it.

Alpha: the API, file formats and commands may still change.

## Build

Requirements: Rust (toolchain from `rust-toolchain.toml`), Node 22 + npm.

    scripts/release.sh            # web UI, then target/release/connor (UI embedded)
    scripts/release.sh --install  # also copy to ~/.cargo/bin/connor

`connor check` also needs `rustup component add rust-analyzer` for Rust code.

## Use

    connor init     # component metadata, .connor.spec drafts and AGENTS.md for a repo
    connor check    # architecture findings (exit 1), first failing stage; --all, --format json, -v (index cache state), --explain C0004
    connor check --fix   # mechanical fixes (C0001 drafts, stale uses/allow); --dry-run diff, --fix-uses adds C0004 to uses
    connor api snapshot  # approve the public Rust API of every component: writes connor-api.json
    connor api diff      # items added / removed / changed since connor-api.json (exit 1 on drift); --format json
    connor serve    # web UI + API on 127.0.0.1:3001; open the printed URL (session token)
    connor chat     # scoped agent in the terminal

Model settings come from the environment: `CONNOR_PROVIDER` (`anthropic` or `openai`),
`CONNOR_MODEL`, and the provider key (`ANTHROPIC_API_KEY` or `OPENAI_API_KEY`;
`*_BASE_URL` for compatible endpoints such as OpenRouter).

Record and replay model calls (for tests, no network, no cost):
`CONNOR_RECORD=<dir>` writes each call (request + response) to `<dir>/0001.json`, …;
`CONNOR_REPLAY=<dir>` returns those responses in order instead of calling a provider
and fails when the system prompt, message roles, or tool names differ.
Example fixture and test: `apps/backend/tests/fixtures/replay/`, `apps/backend/tests/replay.rs`.

## Develop

    scripts/run_local.sh   # backend under cargo-watch + Vite with HMR; reads .env

Project rules for contributors and agents: `AGENTS.md`, `rust.md`.
