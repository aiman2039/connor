component apps/backend/src/agent
purpose "Connor's native agent loop and its scoped tools (read anywhere; gated writes and commands)."
uses apps/backend/src/config, apps/backend/src/llm, apps/backend/src/scope, apps/backend/src/spec
# The agent reaches models only through llm; it never sees stored credentials.
never apps/backend/src/providers, apps/backend/src/routes, crates/credentials
