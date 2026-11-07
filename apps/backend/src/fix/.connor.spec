component apps/backend/src/fix
purpose "`connor check --fix`: mechanical fixes for check findings; never decides intent."
uses apps/backend/src/check, apps/backend/src/error, apps/backend/src/init, apps/backend/src/scip, apps/backend/src/scope, apps/backend/src/spec
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
