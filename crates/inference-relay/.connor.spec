component crates/inference-relay
purpose "Single streaming HTTP send with Retry-After header parsing."
# Transport only: no wire mapping, no credentials.
never apps/backend, apps/cli, apps/frontend, crates/anthropic-compat, crates/credentials, crates/openai-compat
