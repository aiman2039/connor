component crates/credentials
purpose "Stateless OAuth PKCE browser, device code, and token refresh flows."
# OAuth and tokens stay isolated from the wire-format and transport crates.
never apps/backend, apps/cli, apps/frontend, crates/anthropic-compat, crates/inference-relay, crates/openai-compat
