# Getting started

Connor is alpha. Commands and file formats can change.

## Requirements

- Rust. The repo pins the toolchain in `rust-toolchain.toml`; `rustup` installs it on first use.
- Node 22 and npm, to build the web UI.
- `rust-analyzer`, for `connor check` on Rust code:

      rustup component add rust-analyzer

- `scip-typescript`, for `connor check` on TypeScript code. Connor looks for
  `node_modules/.bin/scip-typescript` in the TypeScript project folder or a parent folder
  inside the repo, then on `PATH`. Add it as a dev dependency and install:

      npm install --save-dev @sourcegraph/scip-typescript

- An API key for the agent (`connor chat`, `connor tui`, `connor acp`, the agent panel).
  `connor check` and `connor init` need no key. See [agent.md](agent.md#providers).

## Install

Prebuilt binaries (web UI embedded) for macOS arm64, macOS x86_64 and Linux x86_64 are
published on GitHub Releases; `scripts/install.sh` downloads the right one, checks its
sha256 and copies `connor` to `~/.local/bin`:

    curl -fsSL https://raw.githubusercontent.com/aiman2039/connor/master/scripts/install.sh | sh

While the repository is private, anonymous downloads fail: use
`gh release download <tag> -R aiman2039/connor -p '*<target>.tar.gz'` and unpack it.

Or build from source:

    git clone https://github.com/aiman2039/connor
    cd connor
    scripts/release.sh            # builds the web UI, then target/release/connor
    scripts/release.sh --install  # also copies it to ~/.local/bin/connor

The web UI is embedded in the binary. A plain `cargo build -p connor-cli` skips the UI
build; `connor serve` then shows "The Connor web UI is not built".

Check the install:

    connor --version     # connor 0.1.0-alpha.1
    connor --help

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

### 2. Ignore Connor's local state

Connor writes an index cache to `.connor-cache/` and threads, worktrees and logs to
`.connor-state/`. Your own settings for this repo go in `.connor/settings.local.jsonc`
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

### 5. Open the web UI

    connor serve

It prints one URL:

    Connor is running: open http://127.0.0.1:3001/?token=94166be7…

Open that exact URL. The token sets a cookie; without it the API answers 401.
`--port` changes the port. Stop with Ctrl+C. See [interfaces.md](interfaces.md).

## Next

- [components.md](components.md): `.connor.jsonc` and `.connor.md`.
- [check.md](check.md): findings and fixes.
- [agent.md](agent.md): the scoped agent.
- [interfaces.md](interfaces.md): web UI, `connor chat`, `connor tui`, Zed.
- [troubleshooting.md](troubleshooting.md).
