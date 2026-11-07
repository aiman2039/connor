component apps/backend/src/config
purpose "Rules, Skills, Hooks toggles and per-turn system prompt compiler."
# Static analysis and shared plumbing: no models, no agent, no HTTP layer.
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/providers, apps/backend/src/routes
