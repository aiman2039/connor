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
