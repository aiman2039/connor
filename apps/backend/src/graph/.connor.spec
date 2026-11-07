component apps/backend/src/graph
purpose "Deterministic code graph: files, functions and components modes, trace, layout, archify export."
uses apps/backend/src/check, apps/backend/src/error, apps/backend/src/scip, apps/backend/src/scope
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
