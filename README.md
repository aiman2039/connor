# Connor

A scoped coding-agent harness. Each component folder declares what it is and what it
may depend on. `connor check` enforces that against the real code, and the agent works
inside one component at a time, asking before it writes outside it.

Alpha: the API, file formats and commands may still change.

## Quick start

Requirements: Rust (toolchain from `rust-toolchain.toml`), Node 22 + npm,
`rustup component add rust-analyzer`.

    scripts/release.sh --install   # build the web UI and target/release/connor; copy to ~/.cargo/bin

    cd your-repo
    connor init     # .connor.jsonc + .connor.md per component, and AGENTS.md
    connor check    # architecture findings; exit 1 on findings
    connor serve    # web UI; open the printed URL (it carries the session token)

## Docs

- [Getting started](docs/getting-started.md): install, `connor init`, first check, `connor serve`.
- [Components](docs/components.md): `.connor.jsonc`, `.connor.md` and the `connor` block.
- [connor check](docs/check.md): stages, codes C0001–C0013, `--fix`, `connor api`, CI.
- [The agent](docs/agent.md): scope, worktrees, forks, delegation, hooks, MCP, providers.
- [Interfaces](docs/interfaces.md): web UI, `connor chat`, `connor tui`, Zed (`connor acp`).
- [Troubleshooting](docs/troubleshooting.md).

## Develop

    scripts/run_local.sh   # backend under cargo-watch + Vite with HMR; reads .env

Project rules for contributors and agents: `AGENTS.md`, `rust.md`.
