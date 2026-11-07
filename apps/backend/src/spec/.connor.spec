component apps/backend/src/spec
purpose "The .connor.spec DSL: parser and AST for a component's intent (uses, never, allow, flows)."
uses apps/backend/src/error, apps/backend/src/scope
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
