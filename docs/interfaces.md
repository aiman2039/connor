# Interfaces

All four interfaces use the same agent loop and the same saved threads
(`.connor-state/threads/`). A thread started in one can be opened in another.

## Web UI: `connor serve`

    connor serve              # 127.0.0.1:3001
    connor serve --port 4000

Open the URL it prints (`http://127.0.0.1:3001/?token=…`). The token is set as a cookie
and removed from the address bar. The server listens on 127.0.0.1 only.
`CONNOR_TOKEN=<value>` fixes the token; `CONNOR_TOKEN=off` turns the token check off. All `CONNOR_*=off` flags ignore case and surrounding spaces.

Security (`routes/gate.rs`):

- Host check: the `Host` header must be `localhost`, `127.0.0.1` or `[::1]` (no DNS
  rebinding).
- The cookie is `connor_token`, `HttpOnly; SameSite=Strict; Path=/`. Scripts send the
  `x-connor-token` header instead.
- Origin check, also with `CONNOR_TOKEN=off`: a request whose `Origin` is not exactly
  `http://<Host>` gets 403. A request that is not GET or HEAD and has no `Origin` is
  checked on its `Referer`. A WebSocket upgrade needs an `Origin`. Another port is another
  origin: a page on `http://localhost:<other port>`, such as a worktree's
  `scripts.run.dev` server, is refused, although the browser sends it the cookie. Clients
  that send neither header (`connor thread`, `curl`) pass to the token check. Behind the
  Vite dev proxy (`scripts/run_local.sh`) the Host stays the dev server's, so the dev UI
  passes.
- No child process that Connor starts gets `CONNOR_TOKEN` or `CONNOR_URL` (agent
  commands, sandboxed or not, hooks, checks, worktree scripts and run actions, indexers,
  evidence tests, MCP servers, ACP adapters, git): `scope::ChildEnv::scrub` in the shared
  builders (`ProcessHelpers`, `GitHelpers`). So an agent command cannot call the API
  with the token.
- No provider API key reaches them either (#732): the key variables of the providers
  (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `OPENROUTER_API_KEY`) and every `keyEnv` of
  the providers file are removed the same way (`llm::ProviderKeys::protect`, called at
  start-up and each time the providers file is read). An ACP adapter gets back only its
  own provider's key (Claude: Anthropic; Codex: OpenAI; OpenCode: the provider its model
  names), never a `keyEnv` key. A repo file cannot change this.

The `/api` request and reply types are checked twice: `cargo test` keeps the generated
TypeScript types and `apps/backend/http-routes.txt` in sync with the code, and
`connor api diff --wire` compares them with the `connor-wire.json` snapshot and flags
breaking wire changes (see [check.md](check.md#http-wire-compatibility)).

The page has three areas. Both side panels can be resized and hidden.

### Chart (center)

The graph of the repo. "View" switches between `components`, the matrix, `files` and
`functions`.

A tab bar on top of the center pane names what it shows: `Chart | Diff | Editor | Review | Fleet`
(plus the open view when it is another one: an agent view, a state machine, or a top-bar
page: Providers, Usage, Settings, which open in the center between the left panel and the
right panel), with the left and right panel toggles at its ends. It is the same row on the
chart and on every other workspace view; a top-bar page (Providers, Usage, Settings) has
its tab in the top bar only, so the row is hidden there. The chart header and toolbar show only on the chart (the
matrix is a chart view, so they stay with it). The Chart tab or Esc returns to the chart. Diff is the open thread's worktree diff (the same view as `/diff` and
the worktree row's Diff), Review shows the thread's last `/review` or runs one, Editor
opens the last file again.

- Click a node to select it; double-click to drill in. Right-click a node, an edge or the
  canvas for a menu ("Agent with this edge…", "Show edge details", "Open <file:line>",
  Arrange, Reset positions, Fit view, …).
- Drill-down in the components view: a folder that holds components (for example
  `apps/backend` or `apps/backend/src`) shows its nearest child components, with the code
  edges between them and every declared `uses` (dotted where no counted code edge backs it;
  where code links the pair too, the pair is one edge with both marks). Edges
  from or to deeper components roll up to their child component. The folder's other
  files (for example `lib.rs`, `main.rs`) are one "<component> (own files)" node; drill it
  to see those files. A component outside the folder that an edge reaches is a dashed
  stub; drill a stub to go to that component. A folder without child components, a file
  (its symbols) and the files and functions views show the real folder contents.
- Dense levels (16 or more nodes, or 40 or more edges; for example `apps/backend/src`):
  nodes are small cards (title, `in N out M` = nodes with an edge to it / from it), and
  parallel edges between two nodes are one edge (`×N` in its label). Edges are faint
  (curves with Layout → Arrows on Auto); point at a node (or select it) to draw its own edges strong (blue = out,
  purple = in) with their labels and to fade the nodes it does not touch. ELK merges the
  edges at each card (`elk.layered.mergeEdges`), so edges share trunks instead of one lane
  each. A widely used card (edges in from at least 6 cards and 30% of the level, e.g.
  `error`) shows `⇢N`: its N undeclared edges in are drawn only while you point at or
  select a card, and the layout does not route them; declared edges always stay. A card
  whose spec says `shared` (#723) shows `shared ⇢N` on every level: all N of its edges
  in, declared or not, are drawn on focus only, and the footer counts "N shared". The
  automatic fit does not zoom out below 8 px titles (11 px on other levels): when the
  level does not fit, it shows the most connected part, and the footer says
  "N cards off-screen · Fit all" (the count follows your pans and zooms); Fit all keeps
  every card on screen on this level. Small levels (the root of this repo) look as before.
- The breadcrumb and Home go back up.
- **Search** (toolbar; ⌘F / Ctrl+F when the focus is not in a text field or the editor,
  or `/` on the chart; Esc closes): finds nodes of this level, all components (nested
  ones too; components view only), folders, files and symbols (functions, types and
  constants from the SCIP index). Fuzzy match on name and path; results are grouped by
  kind with the path muted; ↑↓ and Enter, or click. While you type, the nodes of this level
  that do not match are dimmed. A pick goes to the level that shows the result, selects
  and centers it (the Inspector shows it) and pulses it once: a component on its outer
  component's level, a file or folder in its folder level (in the components view: the
  owner component's "own files" view when it has child components), a folder that holds
  components on its own level. A symbol opens its file at the line. The backend part is
  `GET /api/search?query=` → `{folders, files, symbols: [{name, kind, file, line}],
  symbolsNote}` (`symbolsNote` says why symbols are missing when there is no SCIP index).
- **Chart header** (above the toolbar; the chart mockup of #655): the title `Architecture`
  and `N components · N layers · N edges · N not in spec` (components view: the visible
  cards, the root `layers` count when the specs have layers, card pairs with an edge, and
  the pairs in code or seen at runtime that no `uses` declares; other views show the
  footer line), and the search. `Fit`, `−`, the zoom percent (click: 100%) and `+` float
  on the chart's bottom-left corner and replace the React Flow buttons.
- **View** (one dropdown, the button reads `View: …`, with a plain line per entry): Components, Matrix,
  Files, Functions (Matrix is the dependency matrix of the components view, below).
  The toolbar is: breadcrumb and Drill in, then View, Edges, Lens, Options, Layout. **Edges**: Kinds (Deps, Data, Tree) and Show (Declared /
  In code / Runtime: hides the edges known only from the marks that are off; a check
  finding is always drawn).
- **Top bar** (#666): the brand in serif, the `repo / branch` button (the last folder of
  the workspace root and its checked-out branch from `GET /api/health` `branch`, absent
  when HEAD is detached; with the open thread's scope when it is not the root; it opens
  the Threads panel), the page tabs, a search field that opens the ⌘K palette, the
  health, gate and index badges, the graph commit, a bell with the count of threads that
  need the user (blocked, error, done; it opens the Threads panel). Settings is the page tab
  only (no gear icon).
- **Rescan**: the index badge in the top bar (`Code index ready` / `Folder scan only`)
  scans the repository again; so does `rescan` in the ⌘K palette.
- **Lens** (components view): one dropdown (the button reads `Lens: …`; each entry is the
  lens name with a short plain line and a tooltip) picks what the edge colors mean. The
  plan is not in this menu: it is the **Plan** tab beside Chart. The labels are plain words; below, the
  lenses are named by their precise term, which starts each tooltip: Design = Schematic,
  Code links = Code, Rule check = Rules, Flows = Flow, Changes = Change, Live calls =
  Runtime, Agent work = Thread. On the Plan tab, a click on a card puts it into the picked
  step (or takes it out), and a card's menu has **Add to plan** (to the picked step, else a
  new step "Change <folder>") and **Remove from plan**; exactly one lens is active, remembered in this
  browser (`connor.lens`, default Schematic). Keys `1`–`8` switch it while the canvas (or
  nothing) has focus; the canvas menu has one "Lens: …" entry per lens. Switching keeps the
  selection and the drill level.
  - Schematic (the default): the picture is the spec. A card's band is its spec `layer`
    (root `layers`), else its longest-path rank in the declared `uses` (a cycle shares a
    band); inside a band, cards go by tag, then folder. The edges are the claims of the
    check, one per `uses` between visible cards, colored by verdict, plus the findings
    (C0004, C0010, C0019, C0024, cycles); no code edge is drawn. A claim's label (on hover)
    carries the code edges of the pair (`12 data-flow · 1 dependency`); the inspector lists
    them. A proven `uses` one band down is hidden ("Adjacent: N hidden" in Options shows
    them thin and grey); a skip over a band and every finding are always drawn. An
    allowed finding is never red. The card face shows its rules (`service · uses 6 ·
    never 3`). A card dropped in another band (with root `layers`) opens the rule-edit
    dialog for `layer <that band>`; Cancel puts it back, Apply moves it for good. Dropped
    in its own band it keeps the band; the schematic keeps its own pins (a pin keeps only
    the place along the band). On
    this repo's backend level: 53 edges, against 94 in Code.
  - Code: plain dependency edges.
  Schematic and Code have "By layer" in Options (see Layer below); the other lenses do not
  use the layer view.
  - Rules: the check overlay (Violations below) and Boundaries; Recheck runs the check again.
  - Flow: one flow with playback.
  - Change: Compare, History (Trend), Heat and Stale.
  - Runtime: Load trace, Undeclared.
  - Thread: the thread overlay.
  - Plan: the plan overlay.
  Data a lens loaded (a trace, a compare, a picked flow) stays when you switch away and
  shows again when you switch back. **Options** shows the controls of the active lens and
  the filters that work in every lens: Route, Role, Outside, Trace.
- **Overlays** (what each lens draws):
  - Route: the shortest dependency route from the selected node to the next node you click.
  - Role: show only components with one role.
  - Outside: the dashed stubs for components outside the drilled folder. `auto` hides
    them on dense levels (the footer shows how many are hidden), except stubs a declared
    edge reaches (drawn with their declared edges only), and shows them on others.
  - Flow: draw a flow from a `.connor.md`. A playback bar over the chart steps through
    the flow (‹ ›, or Play: one step every 1.6 s). The picked step is drawn thick, earlier
    steps stay, later steps fade. The bar shows the step as written, its verdict, and for a
    proven step its witness path from `connor check` (one call site per hop; click one to
    open the file at that line). An open step (C0011) is dashed and says why it has no
    witness. "All steps" draws the whole flow again.
  - Thread: show one agent thread on the chart. The card that holds the thread's scope
    gets a blue ring; cards with files its worktree changed get an amber border. Arrows:
    green = a `uses` the thread added, red dashed = one it removed (its worktree against
    its base commit), amber dashed = its open change requests (`request_change`), blue
    dotted = its delegated sub-agents (`delegate`). The footer counts them. A thread in
    the main tree (no worktree) shows only its scope, requests and sub-agents. The
    overlay reloads when the thread saves.
  - Plan: show the plan of the open agent thread (`propose_plan`, see
    [agent.md](agent.md#plan-proposal)). Each card with a file of a plan step gets a blue
    border and the step numbers; a card with a plan file outside the thread's scope is
    dashed amber; the scope card gets a ring.
    Options shows the plan's title and a step list: pick a step and the cards it does not
    touch fade ("All steps" shows the whole plan). The footer counts steps, touched cards
    and files off this level. The overlay draws no arrows and reads no rule: the plan
    names files only. It reloads when the thread saves. The plan has its own center tab, **Plan**, beside Chart (key `8` opens it;
    it is not in the Lens menu). The tab shows the chart with the plan marks and, on
    its right, the plan board: name the plan, write a step and press Enter, pick a step
    and click the cards it changes (a second click takes a card out), move or remove
    steps, say how to check the result, then **Approve and run** or **Ask the agent to
    improve it**. A plan can be written from nothing; an agent's plan shows there too.
    The Chart tab goes back to the lens that was on before. While the board shows, the
    Agent panel shows no second plan list.
  - Compare: diff the components graph at a base revision (default `HEAD~10`) with the
    working tree.
  - History: "Trend" draws a small line of findings per commit on each component card
    that had a finding, and the total in the panel, for the last 20 commits (first-parent,
    oldest left). The counts come from saved check runs (see
    [check.md](check.md#findings-trend)); a commit with no saved run is a gap. The slider
    picks a commit and runs Compare against it, so the chart shows what changed since then.
  - Shade: shade components by files changed in the last 10 commits plus uncommitted work.
  - Violations (the Rules lens): the claims from `connor check` on
    the edges. Green = proven `uses`, amber dashed = declared but unused, amber dotted =
    excepted by an `allow`, grey dotted = unchecked, red = undeclared, red dotted = forbidden
    by `never`, red dashed = part of a dependency cycle (C0015), with a dashed box around the
    cycle's cards. Red long-dashed = a symbol that is not exposed (C0019). Other code edges stay drawn; flow steps show their verdict. The footer
    gives `rule checks:` and the verdict counts (where each claim is, drawn, rolled into a node,
    or hidden by a named filter, is the tooltip of `rule checks`), `tests:` and the evidence
    counts, and marks uncommitted changes and a check that is out of date. Each
    count is a link: it opens the **Claims** tab with that filter set.
    "Boundaries" (in the Rules lens) draws the proven `never` rules of the selected card
    on the cards, not as edges (a proven `never` means no dependency exists): a red
    hatched card with a `never` badge is one the selected card never reaches, a dashed
    border and `never direct` is a `never direct` rule, and a grey `never →` badge (`⊘` on small cards) is a card
    whose own `never` covers the selected card. With no selection the footer counts the
    rules; a marked rule counts as drawn, not as `never not reached`.
    An edge with a finding names its code in its label (`undeclared · C0004`). Click it: the
    inspector lists each code with the finding's message and help, and `Why?` shows the
    page of `connor check --explain <code>` (`GET /api/check/explain/{code}`; 404 for an
    unknown code). The ⚠ badge of a card lists its finding codes on hover.
  - Layer: "By layer" lays the components out in bands by their spec `layer`, top layer
    first, from the root `layers` order (children inherit the layer of the component
    above them; components with no layer go in a band below the last). Dependencies that
    go up a layer are red: the C0024 findings of the check, so an allowed one is not
    red (the chart never derives them). It needs a check run and is
    off when the specs have no layers. Moved cards are remembered apart from the plain
    chart.
  - Stale: fade components whose code facts did not change since their description was
    reviewed. "Refresh stale" asks the model to rewrite stale descriptions (saved as
    `draft`).
  - Trace: walk calls and data flow from the selected node.
- **Rule edits from the chart** (reviewed diffs): a card's menu has `Forbid dependency
  on…` (pick a card), `Set layer…` and `Set effects…`; a check edge with a finding has
  `Declare (uses)` (C0004) and `Allow <code> with reason…`; a hidden symbol in the edge
  inspector has `Expose`; a `holds` claim has `Mark unverified…`, an `unverified` one
  `Prove with a test…`. Each opens a dialog with the `.connor.md` diff, the `Tightens:` /
  `Weakens:` lines, and `This edit adds 2 findings · removes 1` (a check run that reads the
  edited spec from memory). Nothing is written before Apply. API: `POST /api/spec/propose
  {component, edits}` gives `{file, base, diff, tightens, weakens, preview}`; `POST
  /api/spec/apply {component, edits, base}` writes it and answers 409 when the file changed
  since `base`. Edit kinds (`SpecEdit`, comment- and order-keeping): `add_uses`,
  `remove_uses`, `add_never`, `remove_never`, `set_layer`, `add_tag`, `remove_tag`,
  `add_expose`, `remove_expose`, `set_effects`, `add_allow` (reason, `until`),
  `remove_allow`, `to_unverified`, `to_holds`. Only the ```` ```connor ```` block changes;
  `.connor.jsonc` and its approval fields never do.
- **Open a thread to fix**: every finding (the edge inspector, the card inspector's
  Findings) and every claim that is not proven (a `holds` or `unverified` statement with
  no proof, a violated or open claim; the inspector Rules section and the Claims tab) has
  `Open a thread to fix`. It starts a thread scoped to the owning component: goal = the
  finding in one line (`Remove the call from check to llm (C0010)`, `Write a test that
  proves "<statement>"`), and a `[context]` note with the finding, the witness path and
  the `connor check --explain` page. When either side can change (C0019 a hidden symbol,
  C0024 a layer break), both ends are offered, each with the rule it changes. A goal that
  already has an open thread shows `thread open` (it opens that thread). Approval
  findings (C0027, C0028) are never offered: only the owner approves.
- **Chart follows check**: only edges `connor check` counts (resolved SCIP references and
  manifest lines) can show a violation. Edges it does not count (an import name, an HTTP
  path, a model edge such as backend `serves` frontend, approved or not) are drawn faint and
  dashed and never red, in the chart, the "By layer" view and the matrix.
- **Legend** (under the chart): what each edge color means, one group per overlay that
  draws something (Check, Flow, Compare, Runtime, Thread, the plain code edges, edges the
  check does not count, model proposals, edges that go up a layer, edge marks), listing
  only the kinds on screen.
- **Edge marks** (#626, components view): each edge says where it is known from:
  **declared** (a `uses` line or a flow step in a `.connor.md`), **in code** (a SCIP
  reference, or an HTTP call to a route from `RouteHelpers::extract`) and **seen at
  runtime** (an edge of the imported trace; the UI adds it, the server keeps no trace).
  The server sets `marks` on every edge of a component pair in `GET /api/graph` (`edges`
  and `declared`). The edge inspector's "Known from" lists the three marks and the gap:
  "in code, not declared" or "declared, never in code". In the code edges a gap is a
  dash (dotted: in code, not declared; `2 4`: declared only) and a runtime sighting is
  the runtime color; the legend's `Marks` group names them. Marks are not findings: never
  red, and an edge the check does not count keeps its faint dashed look.
- **Matrix** (graph view switch or canvas menu "Dependency matrix", components view): a dependency
  structure matrix of all components in place of the chart. Row uses column; a cell counts
  the symbols that cross (calls plus types, HTTP routes, a manifest line counts 1). Cells
  are colored by `connor check` (run when the matrix opens): green = declared `uses`, red =
  undeclared, bold red = forbidden by `never`, amber = declared but unused, allowed or
  unchecked, red = part of a cycle, grey = code the check does not judge (a parent into its
  own child), faint italic = an edge the check does not count (an import name, an HTTP
  path or a model edge). Each row shows fan-in (In), fan-out (Out) and instability `Out / (In + Out)`
  over the dependencies `connor check` counts; a declared but unused `uses`, a parent into
  its own child and an edge the check does not count do not count. Row order:
  dependencies first (the default; a cell above the diagonal is outlined and shows a cycle,
  cycle members are last with red names), layer (bottom layer first from the spec layers,
  so a cell above the diagonal goes up; off without layers), name, or instability. Click a cell for its
  symbols and evidence; click a name to show the component on the chart. The data is the
  components graph and `/api/check`; there is no backend part.
- **State machines** (Inspector section of a component whose spec has a `machine` block;
  needs a check run): "Open" shows the machine as a state diagram in place of the chart.
  The initial state has a start dot and terminal states a double border. Transitions
  between the same two states are one edge with their events stacked; each event is
  colored by the verdict of its claim (green = in the code table, red = differs, C0016
  text in its tooltip; grey dashed = not checked). Click an event to open `.connor.md` at
  its line. Below are the invariants with their C0017 result, and machine findings that are
  not on a line of their own above. When the machine's `enum` is the one the run phase
  names (`apps/backend/src/agent.RunPhase`), the phase of the thread open in the Agent panel
  is highlighted with its last transition, and it follows `phase` events of the run while
  the Agent panel is shown.
- **Layout**: Direction, Spacing, Arrows (Auto and Right-angled: routed right angles;
  Curved; remembered in this browser), Node detail. ELK places the cards and routes the edges around them, with a frame per folder on levels that are not dense. Switching between Files, Functions and Components keeps your place. Clicking into a component with no child components shows its parts (folders and files) with their import links. Edges of a moved card are drawn directly until "Reset positions". Large levels open with 32 cards; "Show 32 more" adds sections up to 128, and search finds the rest. "Arrange" lays out again and keeps nodes you
  moved; "Reset positions" forgets them. Node detail "Full" also shows whole cards on
  dense levels.

### Runtime traces (chart overlay)

Connor draws the calls that really happened between components from a `tracing` trace.
The traced app needs no Connor code; it only writes JSON lines with
`tracing_subscriber` (feature `json`):

```rust
tracing_subscriber::fmt()
    .json()
    .with_span_list(true)    // root-first `spans` on each record: gives span -> child span edges
    .with_file(true)         // `filename`: maps each record to its component
    .with_line_number(true)
    .with_span_events(tracing_subscriber::fmt::format::FmtSpan::NEW) // optional: a `new` record per span
    .with_writer(std::fs::File::create("run.jsonl")?)
    .init();
```

Each line is one record, for example
`{"fields":{"message":"work"},"target":"app::store","filename":"crates/store/src/lib.rs","line_number":9,"span":{"name":"save"},"spans":[{"name":"handle"},{"name":"save"}]}`.

- Component of a record: the deepest `.connor.jsonc` folder of `filename` (repo-relative,
  absolute under the repo, or relative to the target's crate). Without `filename`, the
  `target` module path: crate (`Cargo.toml` package or lib name) → `src/<modules>.rs`
  → its component. Records outside the repo (dependencies) count as `unmapped`.
- Component of a span: the component of its `new` record (`FmtSpan::NEW`), else the
  component most of its own events map to. Span list entries carry only the name and
  fields, so spans with one name in two components take the more common one.
- Edges: parent span → child span, and enclosing span → event, when the two components
  differ. Counts are per span instance (a `new` record, or a change in the span list
  between records); interleaved threads in one file make counts approximate.

`connor trace import run.jsonl` prints the edges table (`--format json` for JSON).
`POST /api/graph/runtime` takes the trace as the body (or `{"path": "traces/run.jsonl"}`
for a repo-relative file; at most 50 MB) and returns
`{edges: [{from, to, count, examples}], unmapped, records, skipped}`. In the web UI,
Overlays → Runtime → "Load trace…" draws the edges thick, dashed and teal with counts;
"Undeclared" marks in red the runtime edges that the caller's `.connor.md` does not
list in `uses`.

### Left panel

Files, threads and rules. Click a file to open it in the editor.

### File editor (center)

Opens in place of the chart. Syntax highlighting for Rust, TypeScript, Markdown, JSON,
TOML, YAML and more. Save with Ctrl+S / ⌘S; a save fails rather than overwrite a file that
changed on disk. Markdown files have a preview. Esc goes back to the chart (it asks first
when there are unsaved changes).

### Right panel

Tabs: **Queue** (One-by-One review items), **Agent**, **Inspector** (details of the
selected node or edge), **Claims** (every claim of the last check).

For a component card the **Inspector** starts with the blocks of the chart mockup (#664):
the head (icon, name, `L<n> · <layer>` from the root `layers` line, and the card status
pill: `● Approved`, `◐ Needs OK` or `◌ No spec`), **Purpose**, **Dependencies** (the
edges not in the spec with **Show calls**, which lists the calls and their places from
the edge evidence, and `Declare`; `Depends on` / `Used by` with the chips `spec`, `code`
and `runtime`), **Spec coverage** (percent, bar, `x of y items covered` and the items
not covered, from the per-component totals of the check's coverage report; a baselined
gap counts as not covered) and the buttons **Open spec** (`<folder>/.connor.md`) and
**Show in code** (opens the component folder in the code tree). The older sections
follow below.

The **Inspector** has a **Rules** section with the spec claims from `connor check`. For a
component card: the claims of the component and of the components inside it, grouped as
`uses`, `never`, each flow and each machine, sorted by label. For an edge between two
component cards: the claims whose two ends roll up to the edge, and the allowed findings
with no claim of their own (an allowed C0004). A row shows the verdict, the claim (click:
opens the `.connor.md` at its line), the detail, the `allow` reason or the reason it is
unchecked, and for a proven `uses` or flow step the witness call sites (click: opens the
code). Before the first check run the section shows **Run the check**.

The **Claims** tab lists every claim of the last check exactly once, by component, with the
same rows plus where the claim is on the chart (components view): `drawn`, `rolled into
<card>` or `hidden by <filter>`. Its counts are the footer's. Filters: verdict, kind,
component and placement (`drawn`, `rolled`, `hidden`, or one hiding filter); they are kept
in this browser (`connor.claimsFilter`). **Select** on a drawn claim selects its edge and
centers it (a `never` mark: its card); on a rolled claim it selects the card.
**Show** on a hidden claim undoes what hides it: `flow not selected` selects the flow,
`never not reached` turns on Boundaries and selects the card, `role filter` clears the
role filter, `hidden cards` shows the hidden cards, `drill level` goes to the top level and
selects the card. The footer counts, the ⌘K palette and `/claims` open the tab.

The **Agent** tab:

- Thread list, "New thread" (scope, goal, provider and model), and the fork button. The
  list has Main first, then threads by last activity, newest first (forks under their
  parent). A row shows the title, else the goal, else the first user message, else
  "Empty thread", then (muted) how long ago it was active and its scope when that is not
  the open thread's scope. The id is in the tooltip. `GET /api/agent/threads` gives each
  header plus `preview` (the first user message, on one line, cut to 80 characters;
  absent when there is none), `last_ms` (the newest save; logs from before this field use
  the file time) and `scope`.
- The transcript. Each tool call shows its status. "⑂ Fork from here" on a reply. The
  thread view's `transcript` also has `notice` entries (`{"kind": "notice", "text"}`: what
  `@path` mentions attached) and `event` entries (`{"kind": "event", "event"}`: a logged
  run event such as a compaction, a check or a hook), so a reopened thread shows the same
  lines as the live run (see [agent.md](agent.md#reopening-a-thread)).
- Permission prompts: allow once, allow always ("Widen scope" for writes), deny.
- Above the transcript, two rows: the thread header (name, state, Switch, fork, new)
  and one status strip: the branch (or the scope, without a worktree), the token count, the
  issue and pull request links, each running run action, the requests button when agents
  filed change requests (Accept or Dismiss), and **Actions ▾**, the thread's one menu. Its
  Worktree part (only with a worktree folder): **Show diff** (what the
  thread changed), **Copy cd** and **Open in terminal** (macOS Terminal; elsewhere it copies
  the `cd`), **Copy merge
  command** (`git merge connor/<id>`; Connor never merges), **Apply to main checkout…**,
  start or stop each run action and show its output, **Draft PR…** / **Push…** and
  **Checks**. Its Thread part: **Inspect prompt…**, **Save lessons to .connor.md…**,
  **Compact history**, **Hand off to a fresh thread**, **Archive thread**, show or hide
  archived threads, **Remove worktree…** (deletes the worktree folder; the branch stays;
  asks "Discard and remove" when there are uncommitted changes) and **Delete thread…**.
- "Compact history" and handoff.
- The todo list of the model (`todo` tool) above the composer; click its header to fold.
- The plan (the model's `propose_plan`, or the user's) above the todo list: each step with
  its files (or "no files yet"). A click on a step shows that step on the chart (it brings
  the components chart forward, from any view that covers it, and switches to the Plan
  lens); a second click shows the whole plan. **Edit plan**: the title, each step's text,
  move up / down, remove, **Add a step**, **Done**. With no plan (plan mode on, or Show plan)
  the list says "No plan yet" and offers **Add a step** and **Show on chart**. While plan
  mode is on: Approve and run, Ask for changes; Approve and run also after the user changed
  the plan ("your changes, not sent yet"). See [agent.md](agent.md#plan-proposal).
- In the composer bar: the model chip (switch the thread's model; opens Model), the
  **Plan mode: on / off** switch, and **Show plan** while no plan list shows (it shows the
  list and the plan canvas) (see [agent.md](agent.md#plan-mode)). The bar wraps on a narrow
  panel.
- A browser with no main thread of its own (a new profile, cleared site data) opens the
  newest thread named `Main` at the repo root (not archived, not a child thread); only
  when there is none is one made.
- This browser's main thread starts on the server default; when it has no key, on the
  first model with a key; with no key at all, on a signed-in, available CLI instance
  (`model.provider` when it names one, else Claude, then Codex, then another; an unavailable
  instance is never used), and a note says which. With no usable provider the panel does
  not create it: it says "Choose a model to start" with a button to the Providers page. A line that starts with `!` runs a command
  ([`!cmd`](agent.md#cmd)); its output goes with the next message.
- **Inspect prompt…** in the thread's **Actions ▾** menu opens a center view with tabs Message,
  System, Prefix/suffix, Rules, History, Model. Esc goes back to the chart. The composer
  bar shows a warning (it opens the tab) when a prefix or suffix wraps the prompt or the
  rules are over their budget (32k tokens).

### Commands in the web UI

The same slash commands as the terminal UI (see [Slash commands](#slash-commands)) work in
the agent composer: type `/` at the start of the input for a popup that filters as you
type (↑↓ select, Tab completes, Enter runs, Esc closes). ⌘K / Ctrl+K opens a command
palette from anywhere; commands that need arguments are put into the composer as `/cmd `.
Type `@` for the file picker (see [`@path` mentions](#path-mentions)).

## `connor chat`

One message to the agent, then exit. For an interactive session, use `connor tui`.

    connor chat "Add a test for hello"                 # one message, then exit
    connor chat --scope crates/core "Add a test"        # one message in a scope
    connor chat --resume fae9095922ca "Now the docs"    # continue a saved thread
    connor chat --list                                  # saved threads
    connor chat --diff fae9095922ca                     # what a thread changed
    connor chat --remove-worktree fae9095922ca [--force]

When a thread opens it prints the thread id, scope, model, worktree and a context summary:

    thread fae9095922ca · scope `crates/core` · anthropic claude-opus-5-5
    worktree .connor-state/worktrees/fae9095922ca · branch connor/fae9095922ca (Connor never merges it: ...)
    ≡ context ~225 tokens: instructions 119, ...

Other options: `--goal`, `--provider`, `--model`, `--effort`, `--max-steps` (default
50 model calls per message), `--compact-at` (default 150000), `--no-worktree`, `--root`. `--resume <id>` without a
message answers a pending approval. See [agent.md](agent.md).

## `connor tui`

`connor tui [--scope DIR] [--thread ID] [--goal G]` opens a full-screen UI (ratatui) over
the same agent loop and thread store as `connor chat` and the web UI. Left: saved threads
as a tree (forks under their parent), newest activity first, labeled like the web list
(title, goal, first message or "Empty thread", then the age and a different scope, dimmed). Center: the transcript (one line per tool call with
its status: `…` running, `?` waits for you, `✓`, `✗`). Bottom: the message input and a
footer with keys, model, scope, worktree branch and token use (`tok` in / out of all
calls, `ctx` = the last call, as `/status` says; a reopened thread shows the saved
numbers). The model runs in the
background; events show as they arrive. Without `--thread`, the first message starts a
new thread in `--scope`. Also: `--provider`, `--model`, `--effort`, `--max-steps`,
`--compact-at`, `--no-worktree`, `--root` as for `connor chat`.

| Key | Where | Action |
| --- | --- | --- |
| Enter | input | send |
| Alt+Enter, Ctrl+J (Shift+Enter where the terminal reports it) | input | new line |
| Tab | anywhere | next pane |
| Shift+Tab | anywhere | plan mode on / off (footer shows **PLAN**) |
| Ctrl+T | anywhere | fold / show the todo list above the input |
| `!cmd` + Enter | input | run a command through the agent's gate; the output goes with the next message (`!!text` sends `!text`) |
| ↑ ↓ (j k) | threads, transcript | select |
| Enter | threads | open the thread |
| Enter | transcript | expand / collapse a tool result |
| PgUp / PgDn | input, transcript | scroll the transcript |
| n | threads, transcript | new thread |
| f | threads, transcript | fork the open thread after its last finished reply |
| c | threads, transcript | context view: system prompt parts with tokens, prompt wraps, prompt hooks, summary |
| d | threads, transcript | diff view of the open thread's worktree (same as `/diff`) |
| ↑ ↓ PgUp PgDn / ← → / Enter | diff view | scroll / previous, next file / jump to the selected file |
| o / a / d | permission prompt | allow once / allow always / deny |
| Esc, Ctrl+C | during a run | cancel: a running command or model call stops at once (web: the Stop button; `POST /api/agent/threads/{id}/cancel`) |
| q, Ctrl+Q, Ctrl+C (idle) | | quit (during a run: cancel, then quit) |
| / | input | command popup: ↑ ↓ select, Tab complete, Enter run, Esc close |
| ? | empty input | help: every command and key |
| Enter | input, during a run | queue the message on the thread (shown under the input); it starts when the run ends done |
| ↑ / ↓ | input (first / last line) | earlier / later messages and commands of this thread |
| Ctrl+R | input | reverse history search: type to filter, Ctrl+R older, Enter use, Esc cancel |
| Ctrl+G | input | edit the input in `$VISUAL` / `$EDITOR` (fallback `vi`); a non-zero exit keeps the input |
| @ | input | file picker: ↑ ↓ select, Tab / Enter insert `@path `, Esc close (see [`@path` mentions](#path-mentions)) |
| Esc Esc | empty input, idle | rewind picker (same as `/rewind`) |
| Ctrl+S | input | stash the draft; on an empty input, put the last stash back (the footer shows the count) |
| Ctrl+L | anywhere | draw the screen again |
| Ctrl+Z | anywhere | suspend to the shell (Unix only); `fg` comes back |

Queue (#781; docs/agent.md "Message queue"): each message sent during a run waits in the
thread's queue, which the thread store keeps (so the web, the TUI, a lead and
`connor thread prompt --queue` see the same list, and it survives a reload or a restart).
When a run ends done, the first queued message starts the next run. A pause for a
permission keeps the queue until the run ends after your decision; a cancel, a hook
block or an error keeps it for you. `/queue` lists it (a lead's or the CLI's messages are
labelled; a lead's wake notes show as `wake: N threads ended`, #780, see `/wake` and
docs/agent.md "Lead threads"), `/queue send` starts the first message now, `/queue drop <n>` drops one,
`/queue clear` drops all. History: in memory and in `.connor-state/tui-history.jsonl`
(git-ignored, last 500 entries, no repeats in a row). The web composer shows the same
queue under the input (× drops a message, Send now starts the first when no run is in
progress), ↑ / ↓ in a one-line input, and Ctrl+R (a search popup); its history is per
browser (localStorage, last 200).

### Slash commands

The terminal UI and the web UI share one command catalog
(`apps/backend/src/commands`, `GET /api/commands`). A command is recognized only at the
start of the input and is never sent to the model. An unknown command shows an error
(with a "did you mean") in the footer and keeps the input. `//text` sends the message
`/text`. Arguments split on spaces; quotes keep spaces; a last free-text argument takes
the rest of the line. Read-only commands also run during a run; the others say "a run is
in progress". In the web UI, type `/` at the start of the agent composer, or press
⌘K / Ctrl+K anywhere for the command palette.

| Command | Action |
| --- | --- |
| `/help [command]` | list commands and keys (TUI overlay; web: the Commands center view), or one command |
| `/new [goal]` | new thread in the current scope (same as `n`), with an optional goal |
| `/orchestrate [goal]` | new lead thread (#657) in the current scope, as New thread's "Lead thread" switch (in `connor tui` its threads run in the terminal's process); it may start and follow threads (`spawn_thread`, `prompt_thread`, …; docs/agent.md "Lead threads"). Fleet's "Stop children" cancels its working threads, and "Stop lead and children" the lead too (terminal: `s` or `S` twice on the lead in `/fleet`); the lead itself can `stop_thread` its own children |
| `/fork` | fork the open thread after its last finished reply (same as `f`) |
| `/clear` | clear the visible transcript only; the thread and its history stay (open it again to see all) |
| `/threads` (`/resume`) | TUI: focus the thread list; web: open the thread picker |
| `/quit` (`/exit`) | TUI only: quit (same as `q`) |
| `/diff [path]` | the thread's worktree diff against its base: file list with +/- counts and the colored diff (TUI overlay; web: the Diff center view, Unified or Split side by side, line comments in both); `path` keeps one file or folder; also during a run |
| `/worktree` | path, branch, base commit, whether the folder exists, uncommitted files, and the merge command |
| `/worktree merge-command` | `git merge connor/<id>` (TUI: printed; web: copied). Connor never merges |
| `/worktree remove [--force]` | delete the worktree folder, keep the branch; refuses uncommitted changes without `--force`, during a run, and for a delegated thread |
| `/requests [accept\|dismiss <id>]` | open change requests (component, title, from); TUI overlay: Enter accepts (new thread scoped to the component, opened), `d` dismisses; web: center Requests view |
| `/fleet` | Fleet / Needs-You: every blocked, error, done and working thread (delegated ones under their parent; archived and idle left out) with goal, scope, provider and model, the pending request, the files its worktree changed, and stalled runs. TUI overlay: Enter opens the thread, `a` approves its request once, `d` denies, `v` opens its diff; web: the center board (also the rail's Fleet item) with Approve once, Deny, Diff, Open, and Copy cd / Open in terminal for a worktree thread, live from `thread.attention_changed` |
| `/check [component]` | `connor check` (all stages) in the background for the component that holds the thread's scope, or the named one, in the thread's checkout (its worktree; web: `GET /api/check?…&thread=<id>`): code, file:line, message, help. Enter opens the file at the line (web: center editor; TUI: the code around it). The web says when the code index is stale |
| `/rewind` | pick a finished reply (newest first, with its first line) and continue from it in a new thread (a fork); the old thread stays as it is (Connor never rewrites a thread). TUI: overlay, also Esc Esc on an empty input; web: a dialog |
| `/copy [N]` | copy the Nth-latest finished reply (default 1). TUI: OSC 52 plus the first of `pbcopy`, `wl-copy` (Wayland) or `xclip` (X11) found; it says which worked. Web: the browser clipboard, else a selected hidden text field. Also during a run |
| `/export [file] [--force]` | the thread as Markdown: goal, scope, model, summary, then the messages; tool calls and `[context]` notes are collapsed `<details>` (tool results cut to 2000 chars). TUI: writes `connor-thread-<id>.md` (or `file`; a folder gets the default name) in the current folder and refuses to overwrite without `--force`; web: downloads it. API: `GET /api/agent/threads/{id}/export.md` |
| `/plan [on\|off]` | plan mode: the agent reads and proposes; writes and commands that are not read-only are refused without asking (TUI: Shift+Tab; web: the Plan button) |
| `/permissions` | TUI only: the `permissions` mode and where it comes from, and your command rules in order (first match wins), from `~/.connor/permissions.jsonc` (see [agent.md](agent.md#command-rules)). Web: Settings → Permissions changes them. API: `GET`/`PUT /api/agent/permissions` |
| `/scope [revoke <item>]` | the scope, components root → scope with their one-liners, what the agent writes without asking, and what "allow always" remembered (folders, commands, MCP tools). `revoke` takes the number or the text; a folder narrows the scope back. API: `GET`/`DELETE /api/agent/threads/{id}/grants` (`{kind, value}`) |
| `/mcp [restart <name>]` | the thread's MCP servers (`.connor.jsonc` `mcp`, root → scope): command, state (running / starting / not started / failed with the last start error), the tools the model sees or the allowlist. `restart` stops the server and starts it again from the current config (waits for a run). TUI overlay; web: center MCP view with Restart buttons. API: `GET /api/agent/threads/{id}/mcp`, `POST /api/agent/threads/{id}/mcp/{name}/restart` |
| `/hooks` | the thread's hooks, root first: event, command, tools filter, timeout, the folder that lists it, and the last result in this process (blocked / context / failed / ok, how long ago, the first line of the text). API: `GET /api/agent/threads/{id}/hooks` |
| `/spec [component]`, `/spec edit [component]` | the `.connor.md` of the component that holds the scope, or the named one. TUI: overlay with the notes, the ```` ```connor ```` block and its C0008 problems; `/spec edit` opens it in `$VISUAL` / `$EDITOR`, saves it and reports C0008 problems. Web: opens it in the center file editor (Markdown preview) |
| `/components` | every component: folder, title, one-liner, findings in its `.connor.jsonc` / `.connor.md` (not the slow stages). TUI: Enter starts a new thread scoped to it; web: "New thread here", "Open on chart", "Spec". API: `GET /api/components` |
| `/claims` | web only: opens the Claims tab beside the inspector (every claim of the last check, its verdict and place on the chart, with filters) |
| `/feedback` | the local feedback log: counts by source and decision, and the last 20 records (when, source, decision, subject, scope, thread). API: `GET /api/feedback?limit=N` |
| `/goal [text]` | show the thread's goal, or change it; the model sees the new goal from its next call. API: `POST /api/agent/threads/{id}/goal {goal}` |
| `/rename <title>` | a title for thread lists and trees (title, else goal, else first message); the model does not see it. `/rename -` removes it. API: `POST /api/agent/threads/{id}/title {title}` |
| `/providers` | anthropic, openai, openrouter: where the key comes from (environment variable, `/login` key, none), the curated models, which one has the default model. Keys are never shown. TUI overlay; web: Settings → Providers. API: `GET /api/agent/providers` |
| `/login <provider>` | set an API key for this Connor process only (see [agent.md](agent.md#login-keys)). TUI: a masked prompt (dots; Enter saves, Esc cancels); web: the password field in Settings → Providers. Threads use it from their next request. API: `POST /api/agent/providers/{provider}/key {key}` |
| `/logout <provider>` | forget the `/login` key. An environment key stays (unset it and restart). API: `DELETE /api/agent/providers/{provider}/key` |
| `/archive [off\|show\|hide]` | hide the open thread from thread lists (log, worktree and branch stay); `off` shows it again; `show` / `hide` lists archived threads or not (marked archived). The open thread stays listed. Web: also in the thread's Actions ▾ menu. API: `POST /api/agent/threads/{id}/archive {archived}` |
| `/delete [--force]` | delete the open thread after a confirm: the thread log, its delegated threads, and its worktree folder; the branch `connor/<id>` is kept. Refused with uncommitted worktree changes unless `--force`, during a run, and for a delegated thread (it shares its parent's worktree). Web: the confirm says when it is your main thread. API: `POST /api/agent/threads/{id}/delete {force}` |
| `/terminal-setup` | TUI only: find the terminal and show how to make Shift+Enter send Esc+Enter (a new line). Kitty, Alacritty, Ghostty: Enter adds the lines to the config file (a `.connor-backup` copy first); iTerm2, Apple Terminal, WezTerm, VS Code: instructions |
| `/init [component]` | draft or refresh the `.connor.md` of the component that holds the scope, or the named one; see [`/init`](components.md#init) |
| `/<custom> [arguments]` | a [custom command](#custom-commands) from `.connor/commands/<custom>.md` |

| `/review [base]` | the thread's model reviews the thread's changes: the worktree against the commit it started from, or the thread's checkout against the git rev `base` (a thread in the main tree needs one, e.g. `/review HEAD`). Connor sends the diff (whole files only, at most 20 KB per file and 60 KB in total; larger files are listed as "not reviewed"), the `connor check` findings (all stages) of the components the diff touches, and those components' ```` ```connor ```` blocks; the model returns findings `{file, line, severity: high\|medium\|low, title, detail, suggestion}` (bugs and scope or architecture violations, no style nits). TUI: overlay grouped by file, most severe first; Enter shows the code, `s` (or `/review send`) adds the findings as a `[context]` note for the next message. Web: center Review view with severity chips, a click opens the file (main tree) at the line, the check findings below, and **Send to agent**. Not during a run. API: `POST /api/agent/threads/{id}/review {base?}` → `{label, base, files, skipped, components, check, findings, contextNote}`; "Send to agent" posts `contextNote` to `…/context` |
| `/bisect [request]` | this thread's One-by-One review queue (the same one the web **Queue** tab shows when the thread is selected). When the queue is empty, or with a request, the model adds 2–4 items for the request (default: the thread's goal). Web: opens the Queue tab (answer, split, submit there). TUI: overlay with each item's status, options and staged answer; 1-9 pick an option for the selected item, `b` splits it (the model, else Part A / Part B in place), `s` submits the batch (the submit first shows the `unverified "<item>: <answer>" reason "proposed by model"` lines it would add to the scope's `.connor.md`; Accept / Submit without them in the web, `/bisect submit accept` / `/bisect submit reject` in the TUI; nothing is written before that. The answers are added to the thread as a `[context]` note; a staged answer whose target file is outside the scope pauses the submit: Allow once / Widen scope / Deny in the web, `/bisect submit allow` in the TUI); `/bisect answer <n> <text>` stages a free answer, `/bisect split <n> [question]`, `/bisect submit`, `/bisect reopen <n>` makes a submitted (locked) item editable again. The queue is `.connor-state/queues/<thread id>.json`; web and TUI share it under a file lock. Scoped threads saved by older versions are imported once at startup as agent threads with their queues (the old file is kept as `.connor-state/web.legacy.json`). Not during a run |

### Custom commands

A Markdown file in `.connor/commands/` is a slash command named after the file:
`.connor/commands/bugs.md` is `/bugs`. The format is the one Claude Code
(`.claude/commands`) and opencode (`.opencode/commands`) use, so those files work when
copied. Optional YAML frontmatter, then the prompt:

```markdown
---
description: Review one file for bugs
argument-hint: <file> [focus]
model: anthropic/claude-sonnet-4-5
scope: apps/backend
---
Review $1 for bugs. Focus on: $2.
Read the tests next to it first. Full request: $ARGUMENTS
```

- `description`: the line in the `/` popup, the ⌘K palette and `/help` (marked custom).
- `argument-hint`: what to type after the name (shown in usage lines).
- `model` (`provider/model`): the thread switches to this model before the prompt is
  sent, and the UI says so. The thread stays on it (as after `/model`).
- `scope` (a component folder, from the repo root): when it differs from the thread's
  scope, the command starts a new thread scoped there (the UI says so) and runs in it.
- Other keys (`allowed-tools`, `agent`, `subtask`, …) are ignored.

The body is the prompt. `$ARGUMENTS` is all the text after the name; `$1`, `$2`, … are
its words (quotes keep spaces; a missing word is empty). When the body has no
placeholder, the arguments are added at the end as `Arguments: …`. `` !`cmd` `` and
`@file` inside the body are not expanded (type `@path` in the arguments to attach a
file). Running the command sends the prompt as your message in the open thread.

Where Connor looks: `.connor/commands/` at the repo root and in each folder from the root
down to the thread's scope, so `apps/cli/.connor/commands/*.md` serve threads scoped at
`apps/cli` or below. On a name clash the deeper folder wins. A built-in command always
wins: a file named like a built-in or an alias (`help.md`) is skipped. A file is also
skipped when its name is not `a-z`, `0-9` and `-`, its frontmatter has a line that is not `key: value`, its
prompt is empty, its `model` has no `/`, or it is over 64 KB. `/help` lists skipped files
with the reason. Files are read again on each use (typing `/`, Enter), so edits show at
once. Custom commands do not run during a run. They use the main tree, not the thread's
worktree. API: `GET /api/commands?thread=<id>` (`custom: {commands, warnings}`) and
`POST /api/commands/expand {thread, name, args}` → `{name, prompt, model, scope, source}`.

### `@path` mentions

Type `@` in the TUI input or the web composer for a file picker: the files git does not
ignore (tracked and untracked; never `.connor-state`), the scope's files first, then by a
fuzzy score (file-name matches first), at most 50. A pick inserts `@path `. When the
message is sent, each `@path` that names a text file under the thread's root (its
worktree) is attached to that message as a `[context]` note: `[file path]` and the
content, cut like `read_file` (2000 lines, 30 KB). A binary file or a file over 1 MB
gets a note instead of its content; folders, missing files and paths outside the repo
are not attached. The UI says `attached: N files (…)`. `@` starts a mention only at the
start of the input or after a space; trailing punctuation is not part of the path; `@@`
sends a literal `@`. API: `GET /api/files?query=&scope=&thread=` (`{files}`, best
first), and `POST /api/agent/threads/{id}/mentions {"text"}` (attaches the files and
returns `{message, attached, skipped, summary, thread}`; the web then sends `message`).

An `@path` to a PNG, JPEG, GIF or WebP file attaches the image itself (see
[Images](#images)); the UI says `attached: N images (…)` and the TUI transcript shows
`[image: name (size)]`.

### Images

Attach images to a message:

- **Web**: paste an image (clipboard) or drop image files on the composer. Each one shows
  as a thumbnail with × above the input; it is sent with the next message (a message may
  be images only). The transcript shows the images of user messages as thumbnails with
  `name · W×H · size`. During a run, a message with images is not queued: send it again
  when the run ends.
- **TUI**: mention an image file with `@` (`@docs/shot.png`, from the picker). The
  transcript shows `[image: shot.png (12 KB)]`.
- **ACP**: `promptCapabilities.image` is `true`; image content blocks of a prompt are
  attached.

Limits: PNG, JPEG, GIF or WebP (the type is read from the bytes), at most 5 MB each and 8
per message. A file over a limit or of another type is refused with the reason.

Each image is saved once as `.connor-state/attachments/<thread>/<sha256>.<ext>`
(ignored by git); the thread log keeps only `{media_type, path, sha256, name, width,
height, bytes}`, and the bytes are read again for each model call. Anthropic gets an
`image` block (base64 source), OpenAI and OpenRouter an `input_image` with a `data:` URL.
When an attachment file is missing, the model gets the text `[image: name, W×H] (the
attachment file is missing)` instead. When a provider refuses a request with images
(for example, a model without image input), the error says `model … did not accept the
attached image(s): …`. Compaction gives the summarizer `[image: name, W×H]`, never the
bytes.

API: `POST /api/agent/threads/{id}/messages {"text", "images": [{"media_type", "data",
"name"}]}` (`data` is base64 or a `data:` URL; body limit about 55 MB) and `GET
/api/agent/threads/{id}/attachments/{sha256}` (the file, only for an image of that
thread; the session token gate applies). The transcript entry is `{"kind": "image",
"sha256", "media_type", "name", "width", "height", "bytes"}`.

## Scripts and outside agents: `connor thread`

`connor thread` drives the threads of a running `connor serve` over its HTTP API, with
the same session token:

    export CONNOR_URL='http://127.0.0.1:3001/?token=…'   # the URL `connor serve` printed
    id=$(connor thread new "Add a test for parse_args" --scope apps/cli)
    connor thread wait "$id" --timeout 900 && connor thread read "$id"

Commands: `list [--json] [--all]`, `new "<prompt>" [--scope] [--no-worktree] [--orchestrate]` (a lead thread, #657),
`prompt <id> "<text>" [--queue]` (`--queue`: a working thread keeps the message in its queue
and runs it when the current run ends done; exit 0, prints `queued <position>`, or
`started` when the thread had no run and nothing queued), `wait <id> [--until done|idle|blocked] [--timeout <secs>]`,
`read <id> [--last N] [--json]`, `approve <id> [--always]`, `deny <id>`, and `events`
(one JSON line per state change, from `GET /api/agent/attention/events`).

`new` and `prompt` take `--wait [--until done|idle|blocked] [--timeout <secs>] [--json]`:
start the run, wait as `wait` does, then print the assistant's reply (`new` prints the
id first; the state and a pending request go to stderr). With `--json` the output is one
object `{"id", "status", "reply", "pending", "stalled_secs"}` (`reply` is null when the
last message is not the assistant's). The exit code is `wait`'s: 0 done, 1 error, 3
blocked (with `pending`), 4 timed out.

    out=$(connor thread new "Add a test for parse_args" --scope apps/cli --wait --timeout 900 --json)

A stalled run (see docs/agent.md "Stalled runs") stays `working`: `list` adds
`[stalled 3 min]`, `wait` writes `stalled: thread … has sent no event for …` to stderr
once and keeps waiting (`--timeout` still applies).

Exit codes: 0 ok; 1 the run ended in `error`, nothing to approve, or `--until blocked`
saw the run end; 2 could not run; 3 the thread is blocked on an approval (`prompt`
refuses then); 4 `wait` (or `--wait`) timed out; 5 a run is in progress.

The token comes from `CONNOR_URL` (its `?token=`) or `CONNOR_TOKEN`, never from a
command argument. Connor removes both variables from its own child processes, so an
agent command inside Connor cannot use `connor thread`. The client sends it only to loopback hosts and ignores proxy settings.
`connor --skill` prints a SKILL.md that teaches an outside agent (such as Claude Code)
these commands and to leave approvals to the user.

## Zed and other ACP editors: `connor acp`

`connor acp` runs Connor as an [Agent Client Protocol](https://agentclientprotocol.com)
agent: ACP v1, JSON-RPC on stdin/stdout, logs on stderr. The model comes from
`CONNOR_PROVIDER`, `CONNOR_MODEL`, `CONNOR_EFFORT` and the provider key.

In Zed, add a custom agent to `settings.json` (Agent Settings → External Agents → Add
Custom Agent):

```json
{
  "agent_servers": {
    "Connor": {
      "type": "custom",
      "command": "connor",
      "args": ["acp"],
      "env": { "ANTHROPIC_API_KEY": "…" }
    }
  }
}
```

- A new thread in the editor is a Connor thread. The repo root is the git top-level of the
  project folder; the scope is that folder (the whole repo when you open the root).
- `connor acp` cannot show the trust prompt. In a repo that is not trusted, `session/new`
  and `session/load` return an error and nothing from the repo runs. To trust the repo, run
  `connor check` in it in a terminal, add `--trust` to `args`, or set
  `"CONNOR_TRUST_REPO": "1"` in `env`.
- By default the thread works in its own worktree; the first reply says where.
  `"CONNOR_WORKTREES": "off"` in `env` works in place.
- Writes outside the scope, commands not on the allowlist and MCP calls show the editor's
  permission prompt.
- Connor uses its own tools (scope gate, sandbox), not the editor's file system or
  terminal. MCP servers come from `.connor.jsonc`; servers set in the editor are ignored.
- Images in prompts are attached to the message (see [Images](#images)); audio is not
  supported.
- `connor acp --max-steps N --compact-at TOKENS` as for `connor chat`.

The Zed setup was not tested for this guide. The ACP handshake was: an `initialize`
request on stdin returns `agentInfo` `{"name":"connor","title":"Connor","version":"0.1.0"}`
and `promptCapabilities` with `image: true`, `audio: false`.
