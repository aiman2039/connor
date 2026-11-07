component apps/cli
purpose "The `connor` binary: `connor check` (rustc-style text or JSON), `connor chat` (scoped agent in the terminal) and `connor acp` (agent for editors)."
uses apps/backend, apps/backend/src/acp, apps/backend/src/agent, apps/backend/src/api, apps/backend/src/check, apps/backend/src/config, apps/backend/src/feedback, apps/backend/src/fix, apps/backend/src/init, apps/backend/src/llm, apps/backend/src/routes, apps/backend/src/scip, apps/backend/src/scope, apps/backend/src/spec
never apps/frontend

# `connor check`: the CLI runs the checker stage by stage; the dependency stage loads the SCIP index.
flow check
  apps/cli.execute -> apps/backend/src/check.run
  apps/backend/src/check.run -> apps/backend/src/check.stage_findings
  apps/backend/src/check.stage_findings -> apps/backend/src/check.code_facts
  apps/backend/src/check.code_facts -> apps/backend/src/check.load_scip
  emits report
