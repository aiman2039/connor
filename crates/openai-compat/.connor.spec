component crates/openai-compat
purpose "Pure OpenAI Chat/Completions-to-Responses translation, SSE decoder, and accumulator."
# Leaf crate: no app code, no sibling crates (anthropic-compat builds on this one).
never apps/backend, apps/cli, apps/frontend, crates/anthropic-compat, crates/credentials, crates/inference-relay
