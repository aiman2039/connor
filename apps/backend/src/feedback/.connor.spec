component apps/backend/src/feedback
purpose "Local append-only log of human decisions on machine suggestions."
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
