component apps/backend/src/scip
purpose "Runs rust-analyzer and scip-typescript, caches the indexes, and parses them into symbols and references."
uses apps/backend/src/error, apps/backend/src/scope
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
