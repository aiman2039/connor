//! TypeScript verify commands that `run_command` runs without asking (#646): `tsc --noEmit`,
//! `vitest run` and `eslint` without `--fix`.
//!
//! The list is fixed; there is no setting. `ToolHelpers::auto_allowed` uses it only in a
//! trusted repo and with an OS sandbox, and [`super::tools`]' denied flags apply too. A
//! command matches when:
//! - the program is the tool itself (`tsc`), `npx --no-install <tool>` / `npx --no <tool>`
//!   (never downloads a package), or `<repo folder>/node_modules/.bin/<tool>` (a repo-relative
//!   path); never `npm run`, `npm test` or another `package.json` script;
//! - every flag is on the tool's own list ([`TSC`], [`VITEST`], [`ESLINT`]): flags that write
//!   files or start a long-running process (`--fix`, `--watch`, `--outDir`, `--build`,
//!   `-u`/`--update`, `--coverage`, `--outputFile`, `--output-file`, `--cache`, `--ui`, …) are
//!   not, so the command needs approval;
//! - every path (positional or flag value such as `-p`, `--config`, `--root`) stays in the
//!   repo: relative, without `..`.
//!
//! These commands run repo code (`node_modules` binaries, `vitest`/`eslint` configs), so plan
//! mode and untrusted repos never run them without asking.

use std::path::{Component, Path};

/// What follows a flag.
#[derive(Clone, Copy)]
enum Arg {
    /// Nothing: a switch.
    Switch,
    /// Any value that is not a flag (a number, a name or a pattern).
    Value,
    /// A path inside the repo.
    Path,
    /// One of these names (built-in reporters and formatters, never a module path).
    OneOf(&'static [&'static str]),
}

/// One TypeScript tool: its name, the arguments it must start with, the flags it must have,
/// and the flags it may have.
struct Tool {
    name: &'static str,
    leading: &'static [&'static str],
    required: &'static [&'static str],
    flags: &'static [(&'static str, Arg)],
}

/// `tsc --noEmit`: typecheck only. `--build`, `--watch`, `--outDir`, `--declaration`,
/// `--init`, `--generateTrace` and the like are left out.
const TSC: Tool = Tool {
    name: "tsc",
    leading: &[],
    required: &["--noEmit"],
    flags: &[
        ("--noEmit", Arg::Switch),
        ("-p", Arg::Path),
        ("--project", Arg::Path),
        ("--pretty", Arg::Switch),
        ("--skipLibCheck", Arg::Switch),
        ("--strict", Arg::Switch),
        ("--listFiles", Arg::Switch),
        ("--explainFiles", Arg::Switch),
        ("--diagnostics", Arg::Switch),
        ("--extendedDiagnostics", Arg::Switch),
        ("--noErrorTruncation", Arg::Switch),
    ],
};

/// Vitest reporters that print only (`html`, `blob` write files).
const VITEST_REPORTERS: &[&str] = &[
    "default",
    "basic",
    "verbose",
    "dot",
    "tree",
    "tap",
    "tap-flat",
    "json",
    "junit",
    "hanging-process",
    "github-actions",
];

/// `vitest run` with test filters. `-u`/`--update`, `--watch`, `--coverage`, `--outputFile`,
/// `--ui`, `--api`, `--browser`, `--inspect` and `--clearCache` are left out.
const VITEST: Tool = Tool {
    name: "vitest",
    leading: &["run"],
    required: &[],
    flags: &[
        ("-t", Arg::Value),
        ("--testNamePattern", Arg::Value),
        ("--project", Arg::Value),
        ("-r", Arg::Path),
        ("--root", Arg::Path),
        ("--dir", Arg::Path),
        ("-c", Arg::Path),
        ("--config", Arg::Path),
        ("--reporter", Arg::OneOf(VITEST_REPORTERS)),
        ("--environment", Arg::Value),
        ("--pool", Arg::Value),
        ("--bail", Arg::Value),
        ("--retry", Arg::Value),
        ("--testTimeout", Arg::Value),
        ("--maxWorkers", Arg::Value),
        ("--shard", Arg::Value),
        ("--passWithNoTests", Arg::Switch),
        ("--silent", Arg::Switch),
        ("--typecheck", Arg::Switch),
        ("--allowOnly", Arg::Switch),
        ("--no-color", Arg::Switch),
    ],
};

/// ESLint formatters that ship with it (a custom one is a module path).
const ESLINT_FORMATS: &[&str] = &["stylish", "json", "json-with-metadata", "compact", "unix"];

/// `eslint` on repo paths. `--fix`, `--fix-dry-run`, `-o`/`--output-file`, `--cache`,
/// `--init`, `--rulesdir`, `--plugin` and `--resolve-plugins-relative-to` are left out.
const ESLINT: Tool = Tool {
    name: "eslint",
    leading: &[],
    required: &[],
    flags: &[
        ("-c", Arg::Path),
        ("--config", Arg::Path),
        ("--ignore-path", Arg::Path),
        ("-f", Arg::OneOf(ESLINT_FORMATS)),
        ("--format", Arg::OneOf(ESLINT_FORMATS)),
        ("--max-warnings", Arg::Value),
        ("--ext", Arg::Value),
        ("--quiet", Arg::Switch),
        ("--no-warn-ignored", Arg::Switch),
        ("--no-error-on-unmatched-pattern", Arg::Switch),
        ("--report-unused-disable-directives", Arg::Switch),
        ("--no-inline-config", Arg::Switch),
        ("--no-eslintrc", Arg::Switch),
        ("--no-config-lookup", Arg::Switch),
        ("--pass-on-no-patterns", Arg::Switch),
        ("--color", Arg::Switch),
        ("--no-color", Arg::Switch),
    ],
};

const TOOLS: [&Tool; 3] = [&TSC, &VITEST, &ESLINT];
/// `npx` flags that never download a package.
const NPX_NO_INSTALL: [&str; 2] = ["--no-install", "--no"];

pub(in crate::agent) struct TsVerifyHelpers;

impl TsVerifyHelpers {
    /// `argv` is a TypeScript verify command with only safe flags and repo paths.
    pub(in crate::agent) fn allowed(argv: &[String]) -> bool {
        Self::split(argv).is_some_and(|(tool, args)| Self::args_ok(tool, args))
    }

    /// The tool `argv` runs and the arguments after it.
    fn split(argv: &[String]) -> Option<(&'static Tool, &[String])> {
        let first = argv.first()?;
        if first == "npx" {
            let (flag, rest) = argv[1..].split_first()?;
            if !NPX_NO_INSTALL.contains(&flag.as_str()) {
                return None;
            }
            let (name, args) = rest.split_first()?;
            return Some((Self::tool(name)?, args));
        }
        let tool = match first.rsplit_once('/') {
            None => Self::tool(first)?,
            Some((dir, name)) => {
                let bin = Path::new(dir);
                let local = bin.ends_with("node_modules/.bin") && Self::in_repo(dir);
                if !local {
                    return None;
                }
                Self::tool(name)?
            }
        };
        Some((tool, &argv[1..]))
    }

    fn tool(name: &str) -> Option<&'static Tool> {
        TOOLS.into_iter().find(|tool| tool.name == name)
    }

    fn args_ok(tool: &Tool, args: &[String]) -> bool {
        if args.len() < tool.leading.len()
            || tool.leading.iter().zip(args).any(|(want, arg)| want != arg)
        {
            return false;
        }
        let args = &args[tool.leading.len()..];
        let has = |flag: &&str| args.iter().any(|arg| arg == flag);
        if !tool.required.iter().all(has) {
            return false;
        }
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            if !arg.starts_with('-') {
                // tsc reads a `true`/`false` after a switch as its value (`--noEmit false`).
                if arg == "true" || arg == "false" || !Self::in_repo(arg) {
                    return false;
                }
                continue;
            }
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (arg.as_str(), None),
            };
            let Some(&(_, kind)) = tool.flags.iter().find(|(flag, _)| *flag == name) else {
                return false;
            };
            let ok = match kind {
                Arg::Switch => inline.is_none(),
                _ => inline
                    .or_else(|| rest.next().map(String::as_str))
                    .is_some_and(|value| Self::value_ok(kind, value)),
            };
            if !ok {
                return false;
            }
        }
        true
    }

    fn value_ok(kind: Arg, value: &str) -> bool {
        match kind {
            Arg::Switch => false,
            Arg::Value => !value.is_empty() && !value.starts_with('-'),
            Arg::Path => Self::in_repo(value),
            Arg::OneOf(names) => names.contains(&value),
        }
    }

    /// A relative path that never leaves the repo: no root, no `..`, no `~`, not a flag.
    fn in_repo(path: &str) -> bool {
        !path.is_empty()
            && !path.starts_with(['-', '~'])
            && Path::new(path)
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(argv: &[&str]) -> bool {
        let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
        TsVerifyHelpers::allowed(&argv)
    }

    #[test]
    fn typescript_verify_commands_with_safe_flags_are_allowed() {
        for argv in [
            &["tsc", "--noEmit"][..],
            &["tsc", "--noEmit", "-p", "apps/frontend"],
            &[
                "tsc",
                "--project=apps/frontend/tsconfig.json",
                "--noEmit",
                "--pretty",
            ],
            &[
                "npx",
                "--no-install",
                "tsc",
                "--noEmit",
                "-p",
                "apps/frontend",
            ],
            &["npx", "--no", "vitest", "run"],
            &["apps/frontend/node_modules/.bin/tsc", "--noEmit"],
            &["./node_modules/.bin/eslint", "src"],
            &["vitest", "run", "src/api", "-t", "renders the chart"],
            &["vitest", "run", "--root", "apps/frontend", "--reporter=dot"],
            &[
                "eslint",
                "apps/frontend/src",
                "--max-warnings",
                "0",
                "-f",
                "json",
            ],
        ] {
            assert!(allowed(argv), "{argv:?}");
        }
    }

    #[test]
    fn writing_flags_scripts_downloads_and_outside_paths_need_approval() {
        for argv in [
            // tsc must typecheck only.
            &["tsc"][..],
            &["tsc", "-p", "."],
            &["tsc", "--noEmit", "false"],
            &["tsc", "--noEmit", "--outDir", "out"],
            &["tsc", "--noEmit", "--watch"],
            &["tsc", "--build", "--noEmit"],
            &["tsc", "--noEmit", "--generateTrace", "trace"],
            &["tsc", "--noEmit", "-p", "/etc"],
            &["tsc", "--noEmit", "-p", "../other"],
            // vitest: `run` only, no snapshot, coverage or report writes.
            &["vitest"],
            &["vitest", "watch"],
            &["vitest", "run", "-u"],
            &["vitest", "run", "--update"],
            &["vitest", "run", "--coverage"],
            &["vitest", "run", "--coverage.enabled"],
            &["vitest", "run", "--reporter", "html"],
            &["vitest", "run", "--reporter=./my-reporter.js"],
            &["vitest", "run", "--outputFile", "out.json"],
            &["vitest", "run", "--config", "/tmp/evil.config.ts"],
            &["vitest", "run", "-c", "../vitest.config.ts"],
            &["vitest", "run", "--ui"],
            // eslint: never fix, write or load outside code.
            &["eslint", "--fix", "src"],
            &["eslint", "src", "--fix-dry-run"],
            &["eslint", "src", "-o", "out.txt"],
            &["eslint", "src", "--cache"],
            &["eslint", "src", "-f", "./formatter.js"],
            &["eslint", "-c", "~/eslint.config.js", "src"],
            &["eslint", "/etc"],
            // Invocations that download, run scripts or leave the repo.
            &["npx", "tsc", "--noEmit"],
            &["npx", "--yes", "tsc", "--noEmit"],
            &["npx", "--no-install", "prettier", "--check", "."],
            &["npm", "run", "typecheck"],
            &["npm", "test"],
            &["/usr/local/bin/tsc", "--noEmit"],
            &["../x/node_modules/.bin/tsc", "--noEmit"],
            &["bin/tsc", "--noEmit"],
            &["node_modules/.bin/prettier", "--check", "."],
        ] {
            assert!(!allowed(argv), "{argv:?}");
        }
    }
}
