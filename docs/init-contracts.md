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

Run `connor init --auto --refresh --max-calls 100 --max-rounds 2` for model analysis, review and correction.
By default a run works on the components without a complete contract and on those whose code changed since the evidence in their contract.
Use `--component FOLDER` for one folder, or `--all` to review every contract that has no passed review.

In `connor tui`, use `/init --auto --refresh` in a root thread, or without a thread, to preview the main checkout with the model of the thread or of the next one.
First Connor scans the code without a model. It shows the components to fill and to review, and the estimated requests.
Then choose **Run in the background**, **Only the new components**, **All, also the unchanged ones** or **Cancel**.
With `--new` or `--all` the run starts after the scan without this question.
The run works in the background and you can go on with your prompts. It never waits for you. One line above the message shows how far it is, and a notice comes when it is done.
Then `/init` shows the result: **Apply all**, **Apply only those without open points**, **Apply one component…** or **Drop changes**. Esc goes back to the chat and keeps the result until you quit Connor.

| Option | Effect |
|---|---|
| `--new` | only components whose `.connor.md` is missing or not filled yet; their parents get new evidence, but no review |
| `--all` | every contract that has no passed review |
| `--component <folder>` | only this component and the ones inside it |
| `--workers <1-16>` | model requests at once (default 8) |
| `--max-calls <n>` | model requests in total (default: no limit) |
| `--max-rounds <n>` | repair rounds (default 3) |
| `--agent <thread, cli:id or provider/model>` | the model of this run |

`connor init --auto` has the same options, except `--agent`.
A parent whose own code also changed keeps its old evidence with `--new`, so the next run still reviews it.
While the run goes on, its window shows the time, about how long the rest takes, the tokens and the estimated cost, and one row for each component. An agent CLI does not tell tokens, so the window shows no cost for it.
The rows are in groups: **Open points**, **Working**, **Ready to apply**, **Waiting**, **Applied** and **Skipped**. The four marks of a row are its steps read, write, review and fix: `●` done, `◐` now, `○` open, `✕` failed, `·` not needed.
The details of the chosen component show its steps, what the review says, the last error and the change of its contract. From 100 columns they are next to the list.

| Key | Effect |
|---|---|
| ↑ ↓ | choose a component |
| Enter | what you can do with the component (see below) |
| → | the details in the whole window; ↑ ↓ PgUp PgDn scroll, ← or Esc goes back |
| Space | pause or go on; open requests end, and no new one starts |
| + − | one worker more or less, from 1 to 16 |
| / | the run menu: pause, apply all that are ready, workers, limits, model, stop |
| Esc | back to the chat; the work goes on, also when you open another thread |

Enter on a component:

- **Apply it now** writes a contract that is ready; the run goes on. Its evidence comes with the preview at the end. A file that changed since is not overwritten.
- **Try again**, while the run goes on, reviews a contract with open points again, and corrects it if needed. **Try again with a note…** also gives your words to the review and the correction: say what is right, or what to change.
- **Add a note for the model…** is for a component that is not finished; its next requests have the note.
- **Do it next** puts it before the others of the same step. Inner components still come before their parents.
- **Skip it** leaves its contract as it was. The next run asks again.

The run menu:

- **Limit the requests…** sets the most requests of the whole run, with those already sent. At the limit the run ends.
- **Limit the cost…** pauses the run at an estimated cost. Open requests can go a little past it. Going on removes the limit. An agent CLI has no cost, so the option is not there.
- **Change the model…** is for the next requests: `provider/model`, `cli:<id>` or `thread`.

An open point is a review issue that the model did not solve in two corrections. The contract keeps the text with the least severe issues, and the result lists them.
**Apply all** also accepts the open points: these contracts get new evidence, so the next run does not start over on them. With **Apply only those without open points** the next run works on the others again.

`/init` shows the window of the run again.
`/init --stop` cancels the run: open requests end, no contract is written, and the finished work stays saved for the next run.
The preview sends source text to the selected model. There is no default call limit.
Use `/init --auto --refresh --agent cli:codex --max-calls 1600` to set a limit and select a configured CLI instance for this run.
Use `--agent thread` for the current thread or `--agent openai/gpt-5` for an API model.
The progress bar counts requests that ended against the estimate; retries can go past it. Files without indexed definitions still get source review and appear as warnings.
If components need setup, apply that preview first and repeat the command.
The TUI shows progress and reviews the final contracts before it offers the diff.
When a review rejects prose, the model makes small corrections, and all source ranges of the component are reviewed again with the new text, at most two times.
`LOW` issues do not reject a contract, and an issue that the source contradicts is dropped. `--strict` has neither rule.
A correction never changes the checked block or a generated section. What is not corrected shows as drift, most severe first.
Esc in the list of components goes back to the whole preview. A file that could not be written stays in the result, so you can try again. **Apply all** leaves out a file that changed since the run started and names it.
The TUI saves range analyses and successful final reviews in `.connor-state/`. A review is skipped for each range that this contract already passed. Line numbers do not count, so an edit above a range does not repeat its review.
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
Each request has a 15 minute timeout. Its answer has no output limit but the model's own. A prompt over 256 KB requires a smaller component.
Up to eight requests run at once (`--workers`). Components of the same depth are drafted together, children before parents. Each analysis request covers up to four ranges. Independent reviews run in parallel. A dry run can still use paid calls for existing components.
With `--auto --strict --dry-run`, a saved contract without a matching review checkpoint also requires review.
CLI `--dry-run` reads checkpoints but saves none. Set `--max-calls 0` to stop before any paid request.
No model approves a component.

For CI, run `connor init --strict --dry-run` and `connor check` on a trusted checkout.
Use `connor init --auto --strict --refresh` for a reviewed generation run.
A missing index, incomplete range, edited evidence section or failed review requires attention.
When an answer is not usable, Connor asks again for that range alone. If that fails too, the range becomes a gap in the report and the run goes on.
A component that did not pass keeps its old evidence, so the next run works on it again.
With `--strict` there are no corrections or gaps: a failed range, draft or review ends the run with an error.
After interruption, repeat the command. Local files in `.connor-state/` cache successful range analysis by input hash and completed reviews by contract and evidence hash.
Connor reviews the final Markdown after rule selection and repair before it saves a review checkpoint.
The parent review includes direct child claims and owner notes.
Children are reviewed first. A parent is reviewed again only when the text of a child contract changes, not when only its evidence changes.
The first run after this change reviews older checkpoints again. A rejected document stays on disk for owner review.
Drift that the model could not correct requires an owner decision. `connor init --auto` in a shell keeps the old evidence of these contracts.
Only the owner can run `connor approve`.
