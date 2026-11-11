# Third-party notices

## archify

- Project: https://github.com/tt-a1i/archify
- License: Apache License 2.0 (https://www.apache.org/licenses/LICENSE-2.0)
- Copyright (c) 2026 tt-a1i (Archify); Copyright (c) 2025 Cocoon AI (from archify's `NOTICE`)

How Connor relates to archify:

- `GET /api/graph/export` (`apps/backend/src/graph/mod.rs`, `archify_json`) writes a JSON document in archify's input format so Connor graphs open in archify's renderer. The exporter is Connor's own code.
- Connor's chart adapts archify's ideas: edges cite file/line evidence, inferred edges are marked, focus upstream/downstream, route between two nodes, before/after comparison.
- No archify source code, prompts, or assets are included in this repository.

If archify code, prompts, or assets are ever copied into Connor, ship archify's full `LICENSE` and `NOTICE` with them and mark the copied files as modified, as Apache-2.0 section 4 requires.

## Material Icon Theme

- Project: https://github.com/material-extensions/vscode-material-icon-theme
- License: MIT (full text in `apps/frontend/src/files/langs/LICENSE`)
- Copyright (c) 2025 Material Extensions

The coloured file-type icons of the web file tree (`apps/frontend/src/files/langs/*.svg`) are unmodified SVGs from Material Icon Theme, copied from Terminator's `crates/app/assets/langs`.

## Lucide

- Project: https://lucide.dev (npm `lucide-react`)
- License: ISC (https://github.com/lucide-icons/lucide/blob/main/LICENSE)
- Copyright (c) 2026 Lucide Icons and Contributors

The web file tree's folder icons and fallback file icons are Lucide components (`apps/frontend/src/files/TreeIcon.tsx`); the npm package ships its own license.

## Inter and Source Serif 4 fonts

- Projects: https://github.com/rsms/inter (npm `@fontsource-variable/inter`), https://github.com/adobe-fonts/source-serif (npm `@fontsource-variable/source-serif-4`)
- License: SIL Open Font License 1.1 (https://openfontlicense.org)
- Copyright 2016 The Inter Project Authors; Copyright 2014-2021 Adobe (http://www.adobe.com/), with Reserved Font Name 'Source'

The web UI bundles both as unmodified variable WOFF2 files (`apps/frontend/src/main.tsx`); each npm package ships its license text.

## Indexers and ACP adapter bundled in the release archives

Each release archive (`connor-<version>-<target>.tar.gz`) carries unmodified upstream
builds in `tools/`, pinned and sha256-checked (`scripts/tool-pins.sh verify`). Their
license texts are in the archive: `LICENSES/` for the ones whose download has none, and
next to each tool otherwise. Versions are the pins in `apps/backend/src/scip/`.

| Tool | Version | License | Source | License text in the archive |
|---|---|---|---|---|
| rust-analyzer | 2026-10-26 | MIT OR Apache-2.0 | https://github.com/rust-lang/rust-analyzer/tree/2026-10-26 | `LICENSES/rust-analyzer/` |
| Bun | 1.4.4 | MIT; statically links JavaScriptCore/WebKit (LGPL-2) and the libraries listed in its license | https://github.com/oven-sh/bun/tree/bun-v1.4.4, WebKit fork https://github.com/oven-sh/webkit | `LICENSES/bun/LICENSE.md` |
| scip-typescript | 0.4.0 | Apache-2.0 | https://github.com/sourcegraph/scip-typescript | `tools/scip-typescript/…/node_modules/@sourcegraph/scip-typescript/LICENSE` |
| scip-python | 0.6.8 | MIT (Pyright-based) | https://github.com/sourcegraph/scip-python | `tools/scip-python/…/node_modules/@sourcegraph/scip-python/LICENSE.txt` |
| scip-go | 0.2.9 | Apache-2.0 | https://github.com/sourcegraph/scip-go/tree/v0.2.9 | `tools/scip-go/0.2.9/LICENSE` |
| codex-acp (ACP adapter of the Codex CLI instances) | 2.6.0 | Apache-2.0 | https://github.com/agentclientprotocol/codex-acp | `tools/codex-acp/…/node_modules/@agentclientprotocol/codex-acp/LICENSE` |
| `@openai/codex` (npm launcher only, a codex-acp dependency; no Codex binary) | 0.166.0 | Apache-2.0 | https://github.com/openai/codex | `LICENSES/openai-codex/LICENSE` |

The npm dependencies of scip-typescript, scip-python and codex-acp (MIT, ISC, Apache-2.0,
BSD-3-Clause; fixed in `apps/backend/src/scip/bun_locks/`) keep their own license files
in `node_modules`. The adapters are installed without their optional packages, so no
Codex or Claude Code binary is in the archive: the adapters run the user's own CLI.
`claude-agent-acp` is not in the archive (its Claude Agent SDK is under Anthropic's
terms, not an open-source license); `connor tools install claude-agent-acp` fetches it
from npm on the user's machine.

Bun is redistributed unmodified. Per its license, JavaScriptCore/WebKit are LGPL-2: the
patched WebKit source is at https://github.com/oven-sh/webkit and Bun's instructions to
relink it are in `LICENSES/bun/LICENSE.md`.
