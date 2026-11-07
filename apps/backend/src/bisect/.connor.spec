component apps/backend/src/bisect
purpose "In-memory One-by-One review queue and scoped thread state."
uses apps/backend/src/scope
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
