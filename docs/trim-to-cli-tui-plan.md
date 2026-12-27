# Trim Connor to a CLI + TUI Harness

## Status (2026-12-27)

Phases 1 to 5 are done, and steps 1 to 3 of phase 6. Open:

- Phase 6, step 4: `connor tui` inside Terminator with a real API model and real `cli:`
  background lead and delegate runs. The tests cover these runs with a fake agent
  (`apps/cli/src/tui/controller/cli_tests.rs`).
- `connor check` still saves its findings per commit (`.connor-cache/check-history.json`),
  but only the removed web chart read them.

## Phase 1 — Move Shared Code Out of `routes/` and `explore/`
Only five small items in `routes/` and `explore/` are used outside the web server. Move them first:
1. `routes/cli_delegate/` → `agent/cli_delegate/` (local per-turn MCP server for `cli:` delegate, lead tools, `propose_plan`, and `todo`).
2. `routes::{ProvidersView, AgentModels}` → `llm/` (used by TUI `/account` and `/model`).
3. `routes::{QueueFlow, QueuePlace, AskQueueItemsInput, AskQueueSubitemsInput, SubmitQueueInput, SubmitOutcome}` → `queue/` (used by TUI `/bisect`).
4. `routes::{LegacyThreadImport, ImportedThreadModel}` → `agent/` (used by `tui/controller.rs`).
5. `explore::ExplorerHelpers::sibling_imports` → `init/split.rs` (only non-route caller of `explore/`).

## Phase 2 — Wire Full Background Agents into `connor tui`
1. Connect `agent/cli_delegate/` to `apps/cli/src/tui/host.rs` (`TuiThreads`) and `apps/cli/src/tui/bridge.rs`.
2. Enable `ThreadHost::runs_cli` on `TuiThreads` (keeping the `threads.cliRuns` and `threads.costCap` limits).
3. Ensure `cli:` threads (`claude`, `codex`) inside `connor tui` can run background `delegate`, `/orchestrate` lead children, `/fleet` approvals, `/wake`, `propose_plan`, and `todo`.

## Phase 3 — Remove the Web UI, HTTP Server, and Server-Only Commands
1. Delete `apps/frontend/` (~50k lines) and web build tooling (Vite, Node, Playwright scripts/CI jobs).
2. Delete `apps/backend/src/routes/` (~20k lines), `apps/backend/src/graph/` (~3k lines), `apps/backend/src/explore/` (~1k lines), `apps/backend/src/main.rs`, and `apps/backend/http-routes.txt`.
3. Remove server-only CLI parts from `apps/cli/src/`:
   - `connor serve` and `server.rs`
   - `connor thread` (`thread.rs`) and `--skill` (`skill.md`)
   - `connor schedule` (`schedule.rs`) and `agent/schedules/`
4. Remove `connor-wire.json` and `api/wire` (keep `connor-api.json` for public Rust/TS API checks).
5. Drop unused dependencies from `Cargo.toml` (`rust-embed`, `mime_guess`, `imagesize`, `notify`, `ts-rs`, `tower`). Keep minimal `axum` only for the local `cli_delegate` MCP server.

## Phase 4 — Update Specs, Docs, and Add `connor context`
1. Update `../connor`'s `.connor.md`, `.connor.jsonc`, `connor-api.json`, and `connor-coverage.json` for the removed and moved components.
2. Update `README.md`, `AGENTS.md`, `docs/interfaces.md`, `docs/getting-started.md`, and `scripts/release.sh` (Rust-only build + bundled indexers).
3. Add a `connor context <folder>` CLI command over `agent/scope_pack.rs` so external agents or Terminator prompts can pull a component's Scope Context Pack.

## Phase 5 — Use with Terminator (No Embedding)
1. Keep `connor` as a standalone binary on `PATH`.
2. Run `connor tui` inside Terminator panes (Terminator's daemon keeps the PTY and background agents alive if the GUI closes).
3. Run `connor check` from Terminator Tasks, Flows, or Swarm worker checks.
4. Optional later: feed `connor check --json` (or SARIF) into Terminator's Problems tool window.

## Phase 6 — Final Verification
1. Run `cargo nextest run` in `../connor`.
2. Run `cargo clippy --workspace --all-targets -- -D warnings`.
3. Run `connor check` (must exit 0).
4. Test `connor tui` inside Terminator with both API and `cli:` background lead/delegate runs.
