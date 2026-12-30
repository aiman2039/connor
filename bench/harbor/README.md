# Connor in Harbor

`connor_harbor.py` runs `connor chat` as an agent in [Harbor](https://github.com/harbor-framework/harbor)
benchmarks (#900). It was written against Harbor 0.31.0.

## Build Connor for the task images

The release workflow builds on Ubuntu 24.04. That binary can fail on older images (glibc).
Build on an old glibc instead (Debian 11, glibc 2.31), for the CPU of the task images:

    mkdir -p output/harbor
    docker run --rm --platform linux/amd64 -v "$PWD":/src:ro -v "$PWD/output/harbor":/out \
      -v connor-harbor-target:/target -e CARGO_TARGET_DIR=/target -w /src rust:1-bullseye \
      sh -c 'cargo build --release --locked -p connor-cli && cp /target/release/connor /out/'

Alpine (musl) images are not supported. Setup stops with an error when the binary does not run.

A bare binary has no indexers. Runs that use Connor's checks (the "Connor context" arm) need
an archive with the layout of a release: `connor`, and `tools/` beside it
(`connor tools bundle --target <triple> --out <dir>/tools`), in one top folder, as `.tar.gz`.
Rust tasks also need the `rust-src` component in the image: without it `connor check` exits 2.

## Run

    export OPENROUTER_API_KEY=…
    PYTHONPATH=bench/harbor uv run --no-project --python 3.12 --with harbor==0.31.0 \
      harbor run -d <dataset> -a connor_harbor:Connor \
      -m openrouter/deepseek/deepseek-v4.1-flash-1214 \
      --ak package=output/harbor/connor \
      --ak price_input=<usd> --ak price_cache_read=<usd> --ak price_output=<usd>

This calls the model and costs money. Models: `anthropic/…`, `openai/…`, `openrouter/…`.

| `--ak` | Default | |
|---|---|---|
| `package` | required | the binary, or a `.tar.gz` archive |
| `max_steps` | `500` | model calls before Connor stops (`connor chat` alone: no limit) |
| `sandbox` | `off` | `bwrap`: Connor's own sandbox; setup fails when it cannot run |
| `price_input`, `price_output` | none | USD per million tokens; without both, the cost is empty |
| `price_cache_read`, `price_cache_write` | `price_input` | USD per million tokens |
| `reasoning_effort` | Connor's | Anthropic only; other providers are refused |

## What a run does

- Works in the task's tree (`--no-worktree`), trusts it (`CONNOR_TRUST_REPO=1`) and runs
  commands without asking (`CONNOR_PERMISSIONS=auto`). There is no input: what Connor still
  asks (an edit to a rule file, the turn-end gate) is denied.
- `sandbox=off`: the task container is the sandbox. Docker's default settings block the user
  namespaces `bwrap` needs.
- Fetches no indexers, writes no feedback log, sends no notifications.
- MCP servers and skills of a task are not passed to Connor (the log has a warning).

## Results

In the `agent/` folder of the trial:

- `connor.txt`, `connor.err`: the transcript and Connor's errors.
- `calls/0001.json`, …: each model call (`CONNOR_RECORD`), without keys. The token counts
  come from here, so a run that times out keeps the usage of its finished calls. Each file
  holds the whole request: long runs need much disk space.

The cost is tokens times the prices you pass, not the provider's bill. Failed and retried
calls are not in it. `metadata.step_limit` is `true` when Connor stopped at `max_steps`.

Connor sends no OpenRouter routing preferences, so the adapter cannot pin the host and
quantization. Pin them outside Connor before a comparison.

## Test

No network, model or container (after the packages are installed):

    uv run --no-project --python 3.12 --with harbor==0.31.0 --with pytest pytest bench/harbor
