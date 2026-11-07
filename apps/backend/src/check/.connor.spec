component apps/backend/src/check
purpose "Deterministic `connor check` rules over `.connor.jsonc` components."
uses apps/backend/src/api, apps/backend/src/error, apps/backend/src/scip, apps/backend/src/scope, apps/backend/src/spec
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
