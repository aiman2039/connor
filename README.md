# Connor

A scoped coding-agent harness. Each component folder declares what it is and what it
may depend on. `connor check` enforces that against the real code, and the agent works
inside one component at a time. Connor is a standalone CLI and TUI binary: there is no
web UI and no server. By default it runs without asking (`permissions: auto`);
edits to the rule files still ask, and `permissions: ask` makes it ask before it writes
outside its component or runs other commands.

Alpha: the API, file formats and commands may still change.

## Install

Prebuilt releases for macOS arm64, macOS x86_64, Linux x86_64 and Linux arm64 (glibc). Each
is standalone: the indexers `connor check` uses (rust-analyzer, scip-typescript,
scip-python, scip-go, and the Bun that runs the JavaScript ones) ship pinned in the
archive. No rustup component, Node, npm, Python or Go install needed.

    curl -fsSL https://raw.githubusercontent.com/aiman2039/connor/master/scripts/install.sh | sh
    curl -fsSL .../scripts/install.sh | sh -s -- v0.1.0-alpha.1   # a given release

The script picks the archive for your OS/CPU from GitHub Releases (newest release,
pre-releases included, unless you pass a tag or set `CONNOR_VERSION`), checks its
sha256, unpacks it into `~/.local/share/connor/<version>` (`CONNOR_HOME_DIR`) and links
`~/.local/bin/connor` (`CONNOR_INSTALL_DIR`). About 90 MB to download. No sudo.
While the repository is private, anonymous downloads fail: use
`gh release download v0.1.0-alpha.1 -R aiman2039/connor -p '*<target>.tar.gz'` and unpack it,
or build from source.

Or build from source with `scripts/release.sh --install` (needs only Rust; see
[Getting started](docs/getting-started.md)).

## Quick start

Install the release (above): it carries its indexers, so `connor check` works on Rust,
TypeScript, Python and Go code right away. See
[Getting started](docs/getting-started.md#requirements).

    cd your-repo
    connor init              # .connor.jsonc + .connor.md per component, and AGENTS.md
    connor check             # architecture findings; exit 1 on findings
    connor tui               # full-screen agent UI
    connor context <folder>  # print the component scope context pack

## Use with Terminator

Connor stays a standalone binary on `PATH`.

- Run `connor tui` inside Terminator panes. The Terminator daemon keeps the PTY alive.
- Run `connor check` from Terminator Tasks, Flows and Swarm checks.
- Run `connor context <folder>` to pull the component scope context pack into external
  agents or Terminator prompts.
- Later, feed `connor check --format sarif` (or JSON) into Terminator Problems.

## Docs

- [Getting started](docs/getting-started.md): install, `connor init`, first check, `connor tui`.
- [Components](docs/components.md): `.connor.jsonc`, `.connor.md` and the `connor` block.
- [connor check](docs/check.md): stages, codes C0001–C0020, `--fix`, `connor api`, CI.
- [The agent](docs/agent.md): scope, worktrees, forks, delegation, hooks, MCP, providers.
- [Interfaces](docs/interfaces.md): `connor chat`, `connor tui`, Terminator, Zed (`connor acp`).
- [Troubleshooting](docs/troubleshooting.md).

## Develop

    scripts/release.sh --install   # Rust release build, installs ~/.local/bin/connor
    scripts/run_local.sh           # cargo run -p connor-cli -- tui (reads .env)
    scripts/run_local.sh check     # cargo run -p connor-cli -- check

Project rules for contributors and agents: `AGENTS.md`, `rust.md`.

### Release

1. Set `version` in `[workspace.package]` of `Cargo.toml` (e.g. `0.1.0-alpha.2`), run
   `cargo check` to update `Cargo.lock`, and merge that to master.
2. Tag it and push the tag: `git tag v0.1.0-alpha.2 && git push origin v0.1.0-alpha.2`.

`.github/workflows/release.yml` builds `connor-<version>-<target>.tar.gz` (+ `.sha256`) for
each target, bundles the pinned indexers with `connor tools bundle`, and creates the
GitHub Release with generated notes; it fails when the tag does not match the Cargo
version. Versions below 1.0 or with a `-` suffix are marked pre-release. Dry run:
Actions → Release → Run workflow with a tag or branch; it builds and uploads the archives
as workflow artifacts, without a release.
