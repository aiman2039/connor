component apps/backend/src/api
purpose "Public API surface per component from the SCIP index, the approved baseline (connor-api.json), and the drift between them."
uses apps/backend/src/error, apps/backend/src/scip
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
