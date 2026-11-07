component crates/anthropic-compat
purpose "Pure Anthropic Messages (2023-06-01) translation on top of openai-compat."
uses crates/openai-compat
# Builds on openai-compat only.
never apps/backend, apps/cli, apps/frontend, crates/credentials, crates/inference-relay
