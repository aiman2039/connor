component apps/backend/src/providers
purpose "OAuth PKCE/Device flows, SSE relay, and usage audit logs."
uses apps/backend/src/error, crates/anthropic-compat, crates/credentials, crates/inference-relay, crates/openai-compat
never apps/backend/src/agent, apps/backend/src/llm, apps/backend/src/routes

# Proxy a model call: send upstream, decode SSE, accumulate a Responses body.
flow relay
  apps/backend/src/providers.relay_responses_call -> crates/inference-relay.send_once
  apps/backend/src/providers.relay_responses_call -> crates/openai-compat.SseDecoder
  apps/backend/src/providers.relay_responses_call -> crates/openai-compat.ResponsesAccumulator
  emits response

# Normalize Chat Completions / Anthropic Messages requests to the Responses wire format.
flow normalize
  apps/backend/src/providers.normalize_to_responses_wire -> crates/openai-compat.chat_to_responses
  apps/backend/src/providers.normalize_to_responses_wire -> crates/anthropic-compat.messages_to_responses
  crates/anthropic-compat.messages_to_responses -> crates/openai-compat.anthropic_output_limit

# Provider sign-in: browser PKCE, device code, refresh.
flow oauth
  apps/backend/src/providers.start_browser_oauth -> crates/credentials.authorize_url
  apps/backend/src/providers.complete_browser_oauth -> crates/credentials.exchange
  apps/backend/src/providers.start_device_oauth -> crates/credentials.start
  apps/backend/src/providers.poll_device_oauth -> crates/credentials.poll
  apps/backend/src/providers.refresh_connection -> crates/credentials.refresh
  emits tokens
