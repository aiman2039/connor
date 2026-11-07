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
    connor check    # architecture findings (exit 1), --format json, --explain C0004
    connor serve    # web UI + API on 127.0.0.1:3001; open the printed URL (session token)
    connor chat     # scoped agent in the terminal

Model settings come from the environment: `CONNOR_PROVIDER` (`anthropic` or `openai`),
`CONNOR_MODEL`, and the provider key (`ANTHROPIC_API_KEY` or `OPENAI_API_KEY`;
`*_BASE_URL` for compatible endpoints such as OpenRouter).

## Develop

    scripts/run_local.sh   # backend under cargo-watch + Vite with HMR; reads .env

Project rules for contributors and agents: `AGENTS.md`, `rust.md`.
