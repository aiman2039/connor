# Connor Workspace Rules

- Follow `rust.md` for all Rust crates and backend code.
- Keep responses brief, concise, and in ASD-STE100 Simplified Technical English.
- Use established packages first; do not reinvent existing libraries.
- Each component folder owns a `.connor` (JSONC) metadata file and optional `AGENTS.md`.
- Do not run tests or lints in the middle of implementation; run them once at the end.
- Before finishing a change, run `cargo run -q -p connor-cli -- check` (or `connor check`); it must exit 0. Declare new cross-component dependencies in the component's `.connor` `declaredDeps`; use an `allow` entry with a `reason` only when the dependency is intentional and temporary.
