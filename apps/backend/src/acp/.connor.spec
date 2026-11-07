component apps/backend/src/acp
purpose "`connor acp`: Connor as an Agent Client Protocol (v1) agent over stdio, for editors."
uses apps/backend/src/agent, apps/backend/src/config, apps/backend/src/llm, apps/backend/src/scope
# A thin adapter over the agent loop: no HTTP layer, no UI, no stored credentials.
never apps/backend/src/routes, apps/frontend, apps/backend/src/providers, crates/credentials
