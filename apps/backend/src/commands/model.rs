//! Model group (#266): `/model`, `/effort`, `/window`, `/status`.
//!
//! `/model`, `/effort` and `/window` are read-only without an argument (they show the current
//! value), so they also run during a run; with an argument the surface refuses during a run.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(
        "model",
        CommandGroup::Model,
        "Pick a model, or switch this thread to <provider/model>",
    )
    .args(&[ArgSpec::optional("provider/model", ArgKind::Model)])
    .details(
        "Without an argument: the providers and agent CLIs; Enter opens the models of one. Type to search, Ctrl+R reads the lists again. `/model cli:codex/<model>` picks a CLI's model. `/model openai/gpt-5` switches this thread (saved on the thread; the history goes to the new model as it is). A bare model id keeps the provider. The provider needs its API key. In the terminal UI, before a thread exists, it sets the model of the next new thread.",
    )
    .read_only(),
    CommandSpec::new(
        "effort",
        CommandGroup::Model,
        "Show or set this thread's reasoning effort",
    )
    .args(&[ArgSpec::optional("low|medium|high|xhigh|max", ArgKind::Text)])
    .details(
        "Saved on the thread; the default comes from CONNOR_EFFORT / --effort. Only Anthropic models use it. Without an argument it shows the current effort.",
    )
    .read_only(),
    CommandSpec::new(
        "window",
        CommandGroup::Model,
        "Show or set Connor's context window, up to the model's limit",
    )
    .args(&[ArgSpec::optional("tokens|max", ArgKind::Text)])
    .details(
        "The token count at which Connor compacts older turns (default: the model's own context window, `off` = never when it is unknown). Accepts `128000`, `128k`, `1m` or `max`; it cannot be above the selected model's context window. Saved in the user settings as `context.window`. A CLI thread's agent sets its own window. Without an argument it shows the current value and the model's limit.",
    )
    .read_only(),
    CommandSpec::new(
        "status",
        CommandGroup::Model,
        "Model, effort, scope, worktree, tokens, sandbox and MCP servers",
    )
    .aliases(&["usage", "cost"])
    .details(
        "Token totals sum every model call of the thread. Cost is an estimate from the price table (built-in list prices with their date; `prices` in the settings overrides one); a CLI instance reports no tokens, so both are n/a. Works during a run.",
    )
    .read_only(),
];
