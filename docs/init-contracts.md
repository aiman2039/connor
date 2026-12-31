# Component contracts

Run `connor init --dry-run` to see planned files, split proposals, range counts and the estimated work for automatic mode.
Run `connor init` to create missing contracts without a model.
Use `--component path` to limit the work to a component and its children.
With `--refresh`, Connor also updates the child hashes in existing parent contracts.
If a parent has edited evidence or lacks a child entry, review it before a full refresh.
Review proposed splits before you change ownership.

For an existing repository, preview `connor init --refresh --dry-run`.
Then run `connor init --refresh` to add or replace generated evidence.
If only the metadata remains, refresh creates a contract from it and the observed dependencies.
It cannot recover deleted owner notes or rules. Restore those from version control.
Keep owner notes outside the evidence markers.
If someone edited the generated body, move their changes to the owner notes and restore the original section from Git before you retry.
Each file has one checked Connor block.
The diagram shows dependencies, and the source list records SHA-256 hashes.
Test references do not prove claims.
The contract lists detected HTTP handlers and declared entries.
Flow steps show the check verdict and source locations when available.
Each `holds` claim lists its named tests and the strongest evidence tier.
Use `connor check --evidence` for current test results.
Missing symbols can indicate an unsupported language, an empty module or an incomplete index.
The effects list covers direct file, network and process references only.

Run `connor init --auto --refresh --max-calls 100 --max-rounds 2` for model analysis, draft review and repair.

In a root thread in `connor tui`, use `/init --auto --refresh` to preview the main checkout with the thread's model.
Without options it asks what to refresh. With options it starts at once:

| Option | Effect |
|---|---|
| `--new` | only components whose `.connor.md` is missing or not filled yet; their parents get new evidence, but no review |
| `--all` | all components (the default when you give another option) |
| `--component <folder>` | only this component and the ones inside it |
| `--workers <1-16>` | model requests at once (default 8) |
| `--max-calls <n>` | model requests in total (default: no limit) |
| `--max-rounds <n>` | repair rounds (default 3) |
| `--agent <thread, cli:id or provider/model>` | the model of this run |

`connor init --auto` has the same `--new`, `--component`, `--workers`, `--max-calls` and `--max-rounds`.
Esc hides the progress window and the work goes on, also when you open another thread. Repeat `/init --auto --refresh` to see the progress or the finished preview.
`/init --stop` cancels the run: open requests end, nothing is written, and finished analyses stay saved.
The preview sends source text to the selected model. There is no default call limit.
Use `/init --auto --refresh --agent cli:codex --max-calls 1600` to set a limit and select a configured CLI instance for this run.
Use `--agent thread` for the current thread or `--agent openai/gpt-5` for an API model.
The progress bar counts requests against the estimate. Files without indexed definitions still get source review and appear as warnings.
If components need setup, apply that preview first and repeat the command.
The TUI shows progress and checks the final contracts before it offers the diff.
Choose **Apply changes** to write the displayed files or **Drop changes** to discard them.
The TUI saves range analyses and successful final reviews in `.connor-state/`. It skips final reviews when the contract, evidence and child claims match.
Use `--instance ID` for a configured CLI provider.
This sends eligible source, tests, documentation and manifests to the provider.
Review the files for embedded secrets first.
Hidden and ignored files, build directories and common credential paths are excluded.
The estimate uses four bytes per source token. It excludes repeated review context, retries and output.
Actual cost depends on the provider. Both the CLI and TUI enforce a call limit only when you specify `--max-calls`.
If a run fails, the summary includes attempted model calls and estimated input tokens.
Requests blocked by a budget count toward neither total.
Use `--max-input-tokens 50000` to limit the estimated input across requests.
This does not limit the provider invoice or the actual token count.
Each request has a 180 second timeout. A prompt over 256 KB requires a smaller component.
Up to eight requests run at once (`--workers`). Components of the same depth are drafted together, children before parents. Each analysis request covers up to four ranges. Independent reviews run in parallel. A dry run can still use paid calls for existing components.
With `--auto --strict --dry-run`, a saved contract without a matching review checkpoint also requires review.
CLI `--dry-run` reads checkpoints but saves none. Set `--max-calls 0` to fail before any paid request.
No model approves a component.

For CI, run `connor init --strict --dry-run` and `connor check` on a trusted checkout.
Use `connor init --auto --strict --refresh` for a reviewed generation run.
A missing index, incomplete range, edited evidence section or failed review requires attention.
After a rejection, Connor completes the other reviews in that phase and lists the failed components.
If a shared draft fails, the report lists all folders in that draft. A failed draft phase blocks final review.
After interruption, repeat the command. Local files in `.connor-state/` cache successful range analysis by input hash and completed reviews by contract and evidence hash.
Connor reviews the final Markdown after rule selection and repair before it saves a review checkpoint.
The parent review includes direct child claims and owner notes.
Changing them requires another parent review on the next run that includes the parent.
The first run after this change reviews older checkpoints again. A rejected document stays on disk for owner review.
Review findings about existing prose require an owner decision.
Only the owner can run `connor approve`.
