component apps/backend/src/error
purpose "Typed BackendError enum with Axum HTTP status mapping."
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
