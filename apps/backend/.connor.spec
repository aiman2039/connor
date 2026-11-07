component apps/backend
purpose "Axum server for folder-scoped context, static AST graph, and One-by-One review."
uses crates/anthropic-compat, crates/credentials, crates/inference-relay, crates/openai-compat
never apps/cli, apps/frontend
