component apps/backend/src/scope
purpose "Deterministic folder scanner, JSONC parser, tree-sitter AST analyzer, and write gate."
uses apps/backend/src/error
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
