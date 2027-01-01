# Connor

A scoped coding-agent harness. Each component folder declares what it is and what it
may depend on. `connor check` enforces that against the real code, and the agent works
inside one component at a time. Connor is a standalone CLI and TUI binary: there is no
web UI and no server. By default it runs without asking (`permissions: auto`);
edits to the rule files still ask, and `permissions: ask` makes it ask before it writes
outside its component or runs other commands.

Alpha: the API, file formats and commands may still change.

## Install

Prebuilt releases for macOS arm64 and x86_64, Linux x86_64 and arm64 (glibc), and
Windows x86_64. Each is standalone: the indexers `connor check` uses (rust-analyzer,
scip-typescript, scip-python, scip-go where upstream has a build, and the Bun that runs
the JavaScript ones) ship pinned in the archive. No Node, npm or Python install needed.
A Rust repo needs its toolchain with the `rust-src` component (`rustup component add
rust-src`); a Go repo needs `go`.

| OS / CPU | Command |
| --- | --- |
| macOS / Linux | `curl -fsSL https://raw.githubusercontent.com/aiman2039/connor/master/scripts/install.sh \| sh` |
| Windows x86_64 (PowerShell) | `irm https://raw.githubusercontent.com/aiman2039/connor/master/scripts/install.ps1 \| iex` |

For a given release, use `sh -s -- v0.1.1` with `install.sh`, or set
`$env:CONNOR_VERSION = 'v0.1.1'` before `install.ps1`. Both scripts pick the
archive for your OS/CPU from GitHub Releases (newest release, pre-releases included,
unless you pass a tag or set `CONNOR_VERSION`), check its sha256, unpack it under
`CONNOR_HOME_DIR` (`~/.local/share/connor` on Unix, `%LOCALAPPDATA%\connor` on Windows)
and put `connor` on `PATH` through `CONNOR_INSTALL_DIR` (`~/.local/bin` on Unix,
`%LOCALAPPDATA%\connor\bin` on Windows). About 90 MB to download. No sudo or admin.

Release assets are `connor-<version>-<target>.tar.gz` for macOS/Linux and `.zip` for
Windows, each with a `.sha256` file, plus `SHA256SUMS.txt` with every archive. Targets:
`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`,
`aarch64-unknown-linux-gnu` and `x86_64-pc-windows-msvc`. The Windows archive has
rust-analyzer, scip-typescript, scip-python and `codex-acp`; upstream has no `scip-go`
Windows build, so for Go on Windows use Go with
`go install github.com/sourcegraph/scip-go/cmd/scip-go@latest`.

You can also build it from source with `scripts/release.sh --install` (needs only Rust;
see [Getting started](docs/getting-started.md)).

With Rust 1.101 or newer you can also build it from crates.io:

    cargo install --locked connor-cli

This installs the `connor` command without the bundled indexers. Connor finds them on
`PATH` or downloads pinned builds: run `connor tools install` (see
[Getting started](docs/getting-started.md#requirements)).

## Quick start

Install the release (above): it carries its indexers, so `connor check` works on Rust,
TypeScript, Python and Go code right away. See
[Getting started](docs/getting-started.md#requirements).

    cd your-repo
    connor init              # .connor.jsonc + .connor.md per component, and AGENTS.md
    connor check             # architecture findings; exit 1 on findings
    connor                   # opens connor tui in a terminal
    connor --help            # grouped commands and global options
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
- [connor check](docs/check.md): stages, codes C0001–C0040, `--fix`, `connor api`, CI.
- [The agent](docs/agent.md): scope, worktrees, forks, delegation, hooks, MCP, providers.
- [Interfaces](docs/interfaces.md): `connor chat`, `connor tui`, Terminator, Zed (`connor acp`).
- [Troubleshooting](docs/troubleshooting.md).
- [Connor in Harbor](bench/harbor/README.md): the adapter for agent benchmarks.

## Develop

    scripts/release.sh --install   # Rust release build, installs ~/.local/bin/connor
    scripts/run_local.sh           # cargo run -p connor-cli -- tui (reads .env)
    scripts/run_local.sh check     # cargo run -p connor-cli -- check

Project rules for contributors and agents: `AGENTS.md`, `rust.md`.

### Release

One command, from a clean `master`: `scripts/release-all.sh` (`--bump minor`, `--bump major`,
`--dry-run`, or an explicit version such as `scripts/release-all.sh 0.2.0`).
It sets the version, commits `Release v<version>`, tags and pushes; the pushed tag does the rest.

By hand:

1. Set `version` in `[workspace.package]` of `Cargo.toml` (e.g. `0.1.1`) and of
   `connor-backend` in `[workspace.dependencies]`, run
   `cargo check` to update `Cargo.lock`, and merge that to master.
2. Tag it and push the tag: `git tag v0.1.1 && git push origin v0.1.1`.

`.github/workflows/release.yml` builds `connor-<version>-<target>.tar.gz` (macOS/Linux)
or `.zip` (Windows) with `.sha256` files for every target, bundles the pinned indexers
with `connor tools bundle`, smoke-tests the archives on native runners, writes
`SHA256SUMS.txt`, and creates the GitHub Release with generated notes; it fails when the
tag does not match the Cargo version. It then publishes `connor-backend` and
`connor-cli` to crates.io. Only the first version is published by hand:
`cargo publish --locked -p connor-backend -p connor-cli`, then add this repository and
`release.yml` as a trusted publisher in both crates' crates.io settings. Versions below 1.0 or with a `-` suffix are marked
pre-release. Dry run: Actions → Release → Run workflow with a tag or branch; it builds
and uploads the archives as workflow artifacts, without a release.
