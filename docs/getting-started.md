# Getting started

Connor is alpha. Commands and file formats can change.

## Requirements

The release archive is standalone (see [Install](#install)). `connor check` needs an
indexer per language, and the archive carries a pinned, unmodified upstream build of each
in `tools/` beside the binary. Connor uses those first, so every machine indexes with the
versions this release was tested with. No Node, npm, Python or extra download is needed; Rust
code needs the `rust-src` component of its toolchain (below):

| Language | Indexer shipped in the release |
|---|---|
| Rust (a root `Cargo.toml`) | rust-analyzer 2026-10-26 |
| TypeScript (`tsconfig.json` + `package.json`) | scip-typescript 0.4.0, run with Bun 1.4.4 |
| Python (`pyproject.toml`, `setup.py`, `setup.cfg`, `requirements.txt`) | scip-python 0.6.8, run with the same Bun |
| Go (`go.mod`) | scip-go 0.2.9 (none for Intel macOS: no upstream build); needs `go` on `PATH` |

    connor tools list   # each indexer, its version, and where it is (bundled)

The release also carries `codex-acp`, the ACP adapter of the Codex CLI instances.
`connor tools install claude-agent-acp` fetches the Claude Code adapter (no Node or npm);
see [CLI instances](agent.md#cli-instances-local-use).

Rust indexing still uses the repo's own toolchain (`rustc`, `cargo`) for the standard
library and dependencies. It needs the standard library sources: `rustup component add
rust-src` (without them `connor check` reports the Rust code as not indexed). And a TypeScript project needs its `node_modules` (`npm ci`) for
imports to resolve.

Built from source, connor has no bundled indexers. It then looks in the repo
(`node_modules/.bin`), on `PATH` (`~/go/bin` for scip-go), then in `~/.connor/tools`, and
can download the same pinned builds there: in a terminal `connor check` and `connor init`
ask once per tool; elsewhere pass `--fetch-tools`, set `{ "tools": { "fetch": "on" } }` in
`~/.connor/settings.jsonc`, or run `connor tools install`.

A missing indexer never stops `connor init` or `connor check`: the code it covers is
reported as not indexed and the rules of those components as unverified (`connor check`
exits 2). The warning lists, one per line, the commands that install what is missing,
`--fetch-tools`, and `--skip-index typescript|rust|python|go` to skip that indexer on purpose. See
[troubleshooting.md](troubleshooting.md#warning--not-found-its-components-are-not-indexed).

- An API key for the agent (`connor chat`, `connor tui`, `connor acp`).
  `connor check` and `connor init` need no key. See [agent.md](agent.md#providers).

## Install

Prebuilt binaries for macOS arm64 and x86_64, Linux x86_64 and arm64 (glibc), and
Windows x86_64 are published on GitHub Releases; `scripts/install.sh` (macOS/Linux)
downloads the right archive, checks its sha256 and copies `connor` to `~/.local/bin`:

    curl -fsSL https://raw.githubusercontent.com/aiman2039/connor/master/scripts/install.sh | sh

On Windows x86_64, use `scripts/install.ps1` in PowerShell:

    irm https://raw.githubusercontent.com/aiman2039/connor/master/scripts/install.ps1 | iex

While the repository is private, anonymous downloads fail: use
`gh release download <tag> -R aiman2039/connor -p '*<target>.tar.gz'` (or `*.zip` on
Windows) and unpack it.

Or build it from crates.io with Rust 1.101 or newer (no bundled indexers, see
[Requirements](#requirements)):

    cargo install --locked connor-cli

Or build from source (needs only Rust, with the toolchain in `rust-toolchain.toml`):

    git clone https://github.com/aiman2039/connor
    cd connor
    scripts/release.sh            # builds target/release/connor (Rust only)
    scripts/release.sh --install  # also copies it to ~/.local/bin/connor

To make a source build standalone too, bundle the indexers beside it (what the release
does):

    target/release/connor tools bundle --target "$(rustc -vV | sed -n 's/^host: //p')" \
      --out target/release/tools

Check the install:

    connor --version     # connor 0.1.0
    connor --help

Then, in the repo you want to use Connor in, check the machine and the repo:

    connor doctor

It reports the indexers the repo needs, the OS sandbox, `git`, `gh` and its login, the
repo's trust, the settings files, the API key variables and the CLI instances, each as
`ok`, `warn` or `FAIL`, with the command that fixes each problem. It changes nothing: no
download, no prompt, no trust change. See
[troubleshooting.md](troubleshooting.md#start-with-connor-doctor).

## Add Connor to a repo

Run these in the root of a git repo. Connor uses the git top-level of the current
folder as the repo root (`--root` changes it; a relative path starts from the current
folder).

### 1. Preview and run `connor init`

    connor init --dry-run
    connor init

`init` creates a `.connor.jsonc` and a `.connor.md` for the root and for every folder
with a `Cargo.toml` or `package.json`, plus a root `AGENTS.md`. It never overwrites a
file. On a small Rust workspace:

    created .connor.jsonc
    created .connor.md
    created crates/app/.connor.jsonc
    created crates/app/.connor.md
    created crates/core/.connor.jsonc
    created crates/core/.connor.md
    created AGENTS.md
    added .connor-state/ to .gitignore
    added .connor-cache/ to .gitignore
    added .connor/settings.local.jsonc to .gitignore
    7 file(s) created; run `connor check`
    next steps:
      - replace the placeholder `purpose` in .connor.md
      ...

`init` reads the code index, so it fills `uses` with the dependencies it finds:

    # app

    TODO: one line

    ```connor
    component crates/app
    purpose "TODO: one line"
    uses crates/core
    ```

Replace each `TODO: one line` with a real sentence. See [components.md](components.md).

#### Or let a model fill the specs: `connor init --auto`

    connor init --auto --dry-run          # print the diff; write nothing
    connor init --auto                    # the model from CONNOR_PROVIDER / CONNOR_MODEL
    connor init --auto --provider openai --model gpt-5 --effort high
    connor init --auto --instance claude  # a CLI provider instance (`connor providers`)

`--auto` runs `connor init` and `connor check --fix --fix-uses`, then asks the model you
chose to fill each component's `.connor.md` (leaves first; small sibling components share
one ask): the prose sections, its invariants as `unverified "…" reason "proposed by
model"` lines, and rule lines (`never`, `effects`, `layer`). The check decides what
stays: a rule line is kept only when `connor check` passes with it. Then up to
`--max-rounds` (default 3) repair rounds send the spec findings the run caused back to the
model. `--component <folder>` limits the run to one subtree.

The run writes only spec files and commits nothing; review with `git diff`. It never
writes `allow`, never turns a rule off, never writes `connor-coverage.json` or
`connor-api.json`, and never removes a rule that was there before. A finding where the
code breaks a rule (a cycle, a `never` that the code breaks, …) is listed at the end with
its `connor check --explain <code>` hint. Exit codes: 0 = `connor check` passes,
1 = findings are left, 2 = could not run. A second run on an unchanged repo changes
nothing. See [components.md](components.md#connor-init---auto).

### 2. Ignore Connor's local state

Connor writes an index cache to `.connor-cache/` and threads, worktrees and logs to
`.connor-state/`. Your threads are not in the repo: see
[Session data](interfaces.md#session-data). Your own settings for this repo go in `.connor/settings.local.jsonc`
(see [agent.md](agent.md) "Settings"). `init` adds all three to `.gitignore` (it creates
the file when needed and adds only the lines that are missing):

    added .connor-state/ to .gitignore
    added .connor-cache/ to .gitignore
    added .connor/settings.local.jsonc to .gitignore

`init --dry-run` lists them as `would add …`.

### 3. Run `connor check`

    connor check

A clean repo prints:

    ok: 3 components, no findings

Exit codes: 0 = clean, 1 = findings, 2 = could not run. The first run builds the code
index and can take some time; later runs use the cache (`connor check -v` shows which).
See [check.md](check.md).

### 4. Commit

Commit the new files. Agent threads work in git worktrees made from `HEAD`, so a thread
does not see `.connor.jsonc` or `.connor.md` changes that are not committed.

### 5. Start the TUI

    connor tui

The TUI asks what to work on. Type a message to start a thread in the scope, or press `/`
for everything else by name. `Tab` goes to the changes and the threads. See
[interfaces.md](interfaces.md#connor-tui).

### 6. Print a component context pack

    connor context crates/app

`connor context <folder>` prints the component Scope Context Pack: spec, child components,
code edges, public API and no-index findings within the pack token budget. Use it in
external agents and Terminator prompts.

## Use with Terminator

Connor stays a standalone binary on `PATH`.

- Run `connor tui` in Terminator panes. The Terminator daemon keeps the PTY alive.
- Run `connor check` from Terminator Tasks, Flows and Swarm checks (exit 0 clean,
  1 findings, 2 could not run).
- Run `connor context <folder>` from Terminator prompts or other agents.
- Later, `connor check --format sarif` / `--format json` can feed Terminator Problems.

## Next

- [components.md](components.md): `.connor.jsonc` and `.connor.md`.
- [check.md](check.md): findings and fixes.
- [agent.md](agent.md): the scoped agent.
- [interfaces.md](interfaces.md): `connor chat`, `connor tui`, Terminator, Zed.
- [troubleshooting.md](troubleshooting.md).
