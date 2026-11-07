component apps/backend/src/explore
purpose "Lazy drill-down levels: folder children, file entries, and tree-sitter symbols."
uses apps/backend/src/error, apps/backend/src/scope
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
