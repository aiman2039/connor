component apps/backend/src/init
purpose "`connor init`: bootstraps `.connor.jsonc`, `.connor.spec` and AGENTS.md in an existing repo."
uses apps/backend/src/check, apps/backend/src/error, apps/backend/src/scip, apps/backend/src/scope, apps/backend/src/spec
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
