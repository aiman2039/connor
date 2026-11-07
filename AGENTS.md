# Connor Workspace Rules

- Follow `rust.md` for all Rust crates and backend code.
- Keep responses brief, concise, and in ASD-STE100 Simplified Technical English.
- Use established packages first; do not reinvent existing libraries.
- Each component folder owns a `.connor.jsonc` (JSONC metadata, hooks), a `.connor.spec` (intent: `uses`, `never`, `allow`, `flow`), and an optional `AGENTS.md`. `connor spec mermaid` renders the specs.
- Do not run tests or lints in the middle of implementation; run them once at the end.
- Before finishing a change, run `cargo run -q -p connor-cli -- check` (or `connor check`); it must exit 0. Declare new cross-component dependencies with `uses` in the component's `.connor.spec`; use `allow <code> <target> reason "…"` only when the exception is intentional and temporary. Keep `flow` steps true: each step must have a real call behind it.
- Hooks: a component's `.connor.jsonc` may list `hooks` (`user_prompt_submit`, `pre_tool`, `post_tool`, `turn_end`), collected from the root down to the thread's scope. Each hook is an argv command run from the repo root with the event JSON on stdin. Exit 0 continues (stdout may be `{"decision":"block","reason":…}`, `{"context":…}`, or plain text context); exit 2 blocks with stderr as the reason; any other failure is reported and does not block. `scripts/hooks/connor-check.sh` is an opt-in `turn_end` hook that blocks on `connor check` findings; it is not enabled by default because running the check on every turn end is too slow.
- Component checks: a `.connor.jsonc` may list `checks` (`[{ "command": ["cargo", "test", "-p", "x"], "timeoutSecs": 300 }]`). When an agent turn ends, Connor runs the checks of each component (deepest `.connor.jsonc`) the turn wrote into. A failure is shown to the user and sent to the model as a `[check]` note in its next request; it never blocks the turn.
