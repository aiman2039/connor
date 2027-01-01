use clap::builder::StyledStr;
use clap::builder::styling::{AnsiColor, Styles};

pub(super) const fn styles() -> Styles {
    Styles::styled()
        .header(AnsiColor::BrightBlue.on_default().bold())
        .usage(AnsiColor::BrightBlue.on_default().bold())
        .literal(AnsiColor::Green.on_default().bold())
        .placeholder(AnsiColor::Yellow.on_default())
}

pub(super) fn overview() -> StyledStr {
    let palette = styles();
    let blue = palette.get_header();
    let green = palette.get_literal();
    let yellow = palette.get_placeholder();
    StyledStr::from(format!(
        "Connor scoped agent harness

{blue}Usage{blue:#}  {green}connor{green:#} {yellow}[OPTIONS] [COMMAND]{yellow:#}

{blue}Start here{blue:#}
  {green}tui        {green:#}Open the terminal UI (default)
  {green}init       {green:#}Set up Connor in this repo
  {green}check      {green:#}Check component rules

{blue}Agents{blue:#}
  {green}chat       {green:#}Start a chat in one folder
  {green}context    {green:#}Print a component’s context
  {green}memory     {green:#}Add or list repo notes
  {green}worktree   {green:#}List or clean up Git worktrees
  {green}acp        {green:#}Connect an editor over ACP

{blue}Specs and review{blue:#}
  {green}spec       {green:#}Inspect component specs
  {green}api        {green:#}Compare or save the public API
  {green}trace      {green:#}Inspect or verify runtime traces
  {green}approve    {green:#}Approve component facts (owner only)
  {green}hooks      {green:#}Install or remove Git hooks

{blue}Setup and diagnostics{blue:#}
  {green}providers  {green:#}Show provider status
  {green}config     {green:#}Show settings and their sources
  {green}tools      {green:#}List or install tools
  {green}doctor     {green:#}Find setup problems and show fixes
  {green}usage      {green:#}Show token use and estimated cost
  {green}state      {green:#}List or remove saved session data
  {green}help       {green:#}Show help for a command

{blue}Global options{blue:#}
  {green}--trust             {green:#}Trust this repo for this run
  {green}--fetch-tools       {green:#}Fetch missing indexers automatically
  {green}--skip-index {green:#}{yellow}<LANG>{yellow:#} Skip a language index (repeatable)
  {green}-h, --help          {green:#}Show help
  {green}-V, --version       {green:#}Show version

Run {green}connor{green:#} {yellow}<command>{yellow:#} {green}--help{green:#} for details."
    ))
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    #[test]
    fn overview_lists_each_command_once() {
        let mut command = crate::Cli::command();
        command.build();
        let help = command.render_long_help().to_string();
        for sub in command.get_subcommands() {
            let name = sub.get_name();
            assert_eq!(
                help.lines()
                    .filter(|line| line.split_whitespace().next() == Some(name))
                    .count(),
                1,
                "{name}"
            );
        }
    }
}
